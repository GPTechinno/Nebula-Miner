//! The boards' EEPROMs: each holds a 256-byte record naming its board.
//!
//! | Bytes   | Field                                                   |
//! |---------|---------------------------------------------------------|
//! | 0-1     | `"Br"`                                                  |
//! | 2-9     | the layout's hash                                       |
//! | 10-13   | the board's type, ASCII, NUL padded (`HB`, `PSU`, `CB`, `FP`) |
//! | 14-29   | the board's version, ASCII, NUL padded                  |
//! | 30-253  | the board's data, then `0xFF`                           |
//! | 254-255 | CRC-16/IBM-3740 of bytes 0-253, little-endian           |
//!
//! The control board's, the front panel's and the hashboard's are 2-kbit
//! 24x EEPROMs (`eeprom24x`); the PSU board's is the SLG46826's EEPROM block.

use eeprom24x::{Eeprom24x, SlaveAddr};
use embedded_hal_async::i2c::I2c;

use crate::{
    board::{EEPROM_CB, EEPROM_FP, EEPROM_HB, EEPROM_PSU},
    bus::{self, BusMutex},
};

const LEN: usize = 256;

/// CRC-16/IBM-3740: polynomial 0x1021, initial value 0xFFFF, not reflected.
fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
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

/// The ASCII text of a NUL-padded field.
fn text(field: &[u8]) -> &str {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).unwrap_or("?")
}

/// The record of the 24x EEPROM at `addr` (0x50 to 0x57).
async fn read_24x(bus: &'static BusMutex, addr: u8) -> Option<[u8; LEN]> {
    let pins = SlaveAddr::Alternative(addr & 0b100 != 0, addr & 0b010 != 0, addr & 0b001 != 0);
    let mut eeprom = Eeprom24x::new_m24x02(bus::device(bus), pins);
    let mut rec = [0u8; LEN];
    eeprom.read_data(0, &mut rec).await.ok().map(|()| rec)
}

/// The record of the SLG46826's EEPROM block: one byte of word address,
/// then the whole block.
async fn read_slg(bus: &'static BusMutex, addr: u8) -> Option<[u8; LEN]> {
    let mut rec = [0u8; LEN];
    bus::device(bus)
        .write_read(addr, &[0x00], &mut rec)
        .await
        .ok()
        .map(|()| rec)
}

fn log(name: &str, addr: u8, rec: Option<[u8; LEN]>) {
    let Some(rec) = rec else {
        defmt::warn!("{=str} EEPROM at {=u8:#04x}: no answer", name, addr);
        return;
    };
    if &rec[..2] != b"Br" {
        defmt::warn!("{=str} EEPROM: no record ({=[u8]:02x})", name, rec[..2]);
        return;
    }
    let stored = u16::from_le_bytes([rec[254], rec[255]]);
    if crc16(&rec[..254]) != stored {
        defmt::warn!("{=str} EEPROM: bad CRC", name);
        return;
    }
    defmt::info!(
        "{=str} EEPROM: {=str} {=str}",
        name,
        text(&rec[10..14]),
        text(&rec[14..30])
    );
}

/// Logs what each board's EEPROM names.
pub async fn log_all(bus: &'static BusMutex) {
    log("hashboard", EEPROM_HB, read_24x(bus, EEPROM_HB).await);
    log("PSU", EEPROM_PSU, read_slg(bus, EEPROM_PSU).await);
    log("control board", EEPROM_CB, read_24x(bus, EEPROM_CB).await);
    log("front panel", EEPROM_FP, read_24x(bus, EEPROM_FP).await);
}
