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

use embedded_hal_async::i2c::I2c;

use crate::{
    board::{EEPROM_CB, EEPROM_FP, EEPROM_HB, EEPROM_PSU},
    bus::BoardI2c,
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

async fn log(i2c: &mut BoardI2c, addr: u8, name: &str) {
    let mut rec = [0u8; LEN];
    // one byte of word address, then the whole record
    if i2c.write_read(addr, &[0x00], &mut rec).await.is_err() {
        defmt::warn!("{=str} EEPROM at {=u8:#04x}: no answer", name, addr);
        return;
    }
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
pub async fn log_all(i2c: &mut BoardI2c) {
    log(i2c, EEPROM_HB, "hashboard").await;
    log(i2c, EEPROM_PSU, "PSU").await;
    log(i2c, EEPROM_CB, "control board").await;
    log(i2c, EEPROM_FP, "front panel").await;
}
