//! The NerdQAxe++: four BM1370 in a chain on one supply from a three-phase
//! TPS53647 (three CSD95472 power stages), the chips' 1.2 V and 0.8 V I/O
//! supplies from two LDOs, an EMC2302 driving two fans and two TMP1075. An
//! RP2040 (a Pico) sits where the board's display module goes (U30).
//!
//! | Signal | U30 | RP2040 |
//! |--------|-----|--------|
//! | TXD    | 19  | GPIO8 (UART1 TX), to the chips through a level shifter |
//! | RXD    | 20  | GPIO9 (UART1 RX), from them |
//! | RESET  | 2   | GPIO10, the chips' reset, active low, pulled down |
//! | PWR_EN | 5   | GPIO11, the regulator's ENABLE (through JP2), pulled down |
//! | VR_RDY | 6   | GPIO12, the regulator's output ready, pulled up |
//! | LDO_EN | 8   | GPIO13, the chips' I/O supplies, pulled down |
//! | SDA    | 21  | GPIO2 (I2C1 SDA) |
//! | SCL    | 22  | GPIO3 (I2C1 SCL) |
//!
//! The Pico's 3.3 V output feeds the board's 3.3 V rail: the fan
//! controller, the sensors and the bus's pull-ups are up whenever the
//! RP2040 runs. The regulator takes its 5 V from the board's 12 V, so it
//! answers on PMBus only with 12 V in.

use embassy_time::Duration;

pub const BOARD: &str = "NerdQAxe++";
pub const ASIC: &str = "BM1370";
pub const ASIC_CNT: usize = 4;

/// The chain's own supply and frequency.
pub const VDD_MV: u16 = 1150;
pub const FREQ_MHZ: u16 = 600;
/// The chain powers up at this supply, or the one asked if higher.
pub const VDD_START_MV: u16 = 1200;

/// I2C addresses on the board's bus.
/// The chips' supply.
pub const TPS53647: u8 = 0x71;
/// Revision 7's regulator, a TPS546, in the TPS53647's place.
pub const TPS546: u8 = 0x24;
/// The fan controller, two fans.
pub const EMC2302: u8 = 0x2E;
/// The temperature by the chips, and by the regulator.
pub const TMP1075_BOARD: u8 = 0x48;
pub const TMP1075_VRM: u8 = 0x49;

/// The bus's pull-ups are 3.3 kΩ.
pub const I2C_HZ: u32 = 100_000;

/// The chips' serial line at reset, and once set up (25 MHz / (8 × 6)).
pub const ASIC_BAUDRATE: u32 = 115_200;
pub const ASIC_FAST_BAUDRATE: u32 = 520_833;

/// The regulator's phases: three power stages.
pub const PHASES: tps53647::PhaseCount = tps53647::PhaseCount::Three;
/// The regulator's maximum operating current, A.
pub const IMAX_A: u8 = 90;
/// The highest supply the chips get, mV.
pub const VOUT_MAX_MV: u16 = 1400;
/// The supply the regulator is left at while off, the VID table's floor, mV.
pub const VOUT_PARK_MV: u16 = 250;
/// The regulator's over-temperature fault and warning, °C.
pub const OT_FAULT_C: f32 = 115.0;
pub const OT_WARN_C: f32 = 95.0;
/// The input the chain starts on, V: a 12 V input.
pub const VIN_MIN_V: f32 = 11.0;
pub const VIN_MAX_V: f32 = 13.0;
/// The regulator's input over-voltage fault, V.
pub const VIN_OV_FAULT_V: f32 = 14.0;
/// The output over-current fault, over IMAX.
pub const OC_FAULT_OVER_IMAX: f32 = 1.1;
/// The output over-current warning, of the fault.
pub const OC_WARN_OF_FAULT: f32 = 0.9;
/// How long VR_RDY has after the regulator is enabled.
pub const VR_RDY_DELAY: Duration = Duration::from_millis(10);

/// The power-up: every enable low this long, then the I/O supplies this
/// long before the regulator, the core supply this long before the reset
/// is released, and the chips this long out of reset before the first
/// command.
pub const OFF_SETTLE: Duration = Duration::from_millis(250);
pub const IO_SETTLE: Duration = Duration::from_millis(100);
pub const VDD_SETTLE: Duration = Duration::from_millis(500);
pub const RESET_SETTLE: Duration = Duration::from_millis(250);
/// The power-off: the core supply this long down before the I/O supplies.
pub const VDD_DISCHARGE: Duration = Duration::from_millis(500);

/// A die temperature outside these is not a reading, °C.
pub const DIE_MIN_C: f32 = -40.0;
pub const DIE_MAX_C: f32 = 150.0;
/// A die is read this long after the last one: a read holds the chain for
/// about 2.5 s, while bm13xx-chain keeps at most 16 responses, the nonces
/// beyond them lost.
pub const DIE_PERIOD: Duration = Duration::from_secs(5);

/// The chain is stopped above these temperatures, in hundredths of °C.
pub const MAX_DIE_TEMP: i16 = 70_00;
pub const MAX_BOARD_TEMP: i16 = 75_00;
/// The regulator's over-temperature warning.
pub const MAX_VRM_TEMP: i16 = 95_00;
/// The fans keep the hottest die at this temperature, and the board at
/// this one while no die is read, in hundredths of °C.
pub const FAN_TARGET_DIE: i16 = 55_00;
pub const FAN_TARGET_BOARD: i16 = 45_00;
/// The fans run at full speed from these temperatures on, in hundredths
/// of °C.
pub const FAN_FULL_DIE: i16 = 65_00;
pub const FAN_FULL_BOARD: i16 = 70_00;
pub const FAN_FULL_VRM: i16 = 90_00;
/// The fans never run slower than this, in percent.
pub const FAN_MIN_PCT: u8 = 30;
/// How often the sensors are read and the fans set.
pub const COOLING_PERIOD: Duration = Duration::from_secs(1);
