//! The emberOne/00: twelve BM1362 in series on UART1, their supply from a
//! TPS546D24A, two temperature sensors, all on I2C1.

pub const BOARD: &str = "emberOne/00";
pub const ASIC: &str = "BM1362";
pub const ASIC_CNT: usize = 12;

/// The chain's own supply and frequency: 0.35 V per chip in series, 525 MHz.
pub const VDD_MV: u16 = 4200;
pub const FREQ_MHZ: u16 = 525;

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
