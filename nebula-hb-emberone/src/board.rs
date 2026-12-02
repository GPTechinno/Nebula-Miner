//! The emberOne/00: twelve BM1362 in series on UART1, their supply from a
//! TPS546D24A, two temperature sensors, all on I2C1.

use nebula_hicd::{Asic, Board};

pub const BOARD: Board = Board::EmberOne00;
pub const ASIC: Asic = Asic::Bm1362;
pub const ASIC_CNT: usize = 12;

/// I2C addresses.
pub const TPS546: u8 = 0x24;
/// Left of the chain.
pub const TMP1075: u8 = 0x4A;
/// Right of the chain, with a chip's diode on its remote channel.
pub const TMP451: u8 = 0x49;

/// The chips' serial line at reset.
pub const ASIC_BAUDRATE: u32 = 115_200;

/// The chain is stopped above this temperature, in hundredths of °C.
pub const MAX_TEMP: i16 = 95_00;
