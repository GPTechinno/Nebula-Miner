//! The HashHammer 4x70 v2: four BM1370 in parallel behind a level shifter,
//! their supply from a three-phase TPS53647, an I2C expander for the
//! supplies' enables, the dies' diode multiplexer and the LEDs, an ADS1115
//! reading the selected die's diode, a TMP1075 and an EMC2301 fan
//! controller. The module that drives it sits in its 40-pin connector:
//!
//! | Signal       | J200 |
//! |--------------|------|
//! | chain TX, to the chips | 18 |
//! | chain RX, from the chips | 16 |
//! | chips' reset, active low | 19 |
//! | VLS_OE, the level shifter's enable | 40 |
//! | SEL, the board's bus from this module | 33 |
//! | SR_CLK, the board-select token's clock | 29 |
//! | SR_DAT, the token | 31 |
//! | BUTTON, high when pressed (unused) | 13 |
//! | I2C SDA | 27 |
//! | I2C SCL | 28 |
//!
//! The module is not powered by the board: the board's 3.3 V shows on the
//! I2C lines, pulled up by 100 kΩ, and nothing else is driven high while it
//! is off. The supplies' enables are the expander's, on the board's own
//! 3.3 V: they keep their level when the module restarts or goes away.

use embassy_time::Duration;

pub const BOARD: &str = "HashHammer 4x70 v2";
pub const ASIC: &str = "BM1370";
pub const ASIC_CNT: usize = 4;

/// The chain's own supply and frequency.
pub const VDD_MV: u16 = 1150;
pub const FREQ_MHZ: u16 = 600;

/// I2C addresses on the board's bus.
/// The I/O expander.
pub const TCA9535: u8 = 0x20;
/// The fan controller, one fan.
pub const EMC2301: u8 = 0x2F;
/// The production revision's die sensor, which this revision lacks.
pub const TMP468: u8 = 0x48;
/// The board's temperature.
pub const TMP1075: u8 = 0x4A;
// The ADS1115 reading the dies' diodes at 0x4B (its ADDR pin on SCL).
/// The chips' supply.
pub const TPS53647: u8 = 0x71;

/// The I2C bus runs slowly: its pull-ups are 100 kΩ.
pub const I2C_HZ: u32 = 50_000;

/// The chips' serial line at reset, and once set up (25 MHz / (8 × 6)).
pub const ASIC_BAUDRATE: u32 = 115_200;
pub const ASIC_FAST_BAUDRATE: u32 = 520_833;

// The expander's pins (`pinN` of `pca9555`, N = 8 × port + pin): P02 the
// button (unused), P03 to P06 the four LEDs (lit low), P07 the fan
// controller's alert, P10 to P13 chip 0 to 3's diode on the ADS1115, P14 the
// TMP1075's alert (the alerts active low), P15 the chips' I/O supplies'
// enable, P16 the regulator's enable, P17 its VR_RDY.

/// The regulator's phases: three power stages.
pub const PHASES: tps53647::PhaseCount = tps53647::PhaseCount::Three;
/// The highest supply the chips get, mV.
pub const VOUT_MAX_MV: u16 = 1200;
/// The supply the regulator is left at while off, the VID table's floor, mV.
pub const VOUT_PARK_MV: u16 = 250;
/// The regulator's over-temperature fault and warning, °C.
pub const OT_FAULT_C: f32 = 115.0;
pub const OT_WARN_C: f32 = 95.0;
/// The regulator's input over-voltage fault, V: a 12 V input.
pub const VIN_OV_FAULT_V: f32 = 14.0;
/// The output over-current fault, over the regulator's IMAX.
pub const OC_FAULT_OVER_IMAX: f32 = 1.1;
/// The output over-current warning, of the fault.
pub const OC_WARN_OF_FAULT: f32 = 0.9;
/// How long VR_RDY has to rise after the regulator is enabled.
pub const VR_RDY_TIMEOUT: Duration = Duration::from_millis(100);
/// The regulator's efficiency, percent, which gives the input power from the
/// output's.
pub const EFFICIENCY_PCT: u32 = 90;

/// How long the chips stay in reset once their supply is up, then how long
/// they get before their first command.
pub const RESET_HOLD: Duration = Duration::from_secs(5);
/// How often the chips are reset and asked for before giving up.
pub const RESET_ATTEMPTS: usize = 3;
pub const RESET_PULSE: Duration = Duration::from_millis(100);

/// The module restarts, which turns the chips' supply off, when the cooling
/// task stops for this long, or the chain task for MAX_CHAIN_SILENCE more.
pub const WATCHDOG: Duration = Duration::from_secs(5);
pub const MAX_CHAIN_SILENCE: Duration = Duration::from_secs(8);

/// The token's clock: each level held this long.
pub const TOKEN_HALF_PERIOD: Duration = Duration::from_micros(50);
/// Clock pulses that empty the boards' token ring.
pub const TOKEN_RING_CLEAR: usize = 256;

/// One ADS1115 conversion's time at 128 samples a second, with margin.
pub const ADS1115_CONVERSION: Duration = Duration::from_millis(10);
/// The diode multiplexer's settling time.
pub const DIODE_SETTLE: Duration = Duration::from_millis(5);
/// A die diode at its constant current drops between these, V.
pub const DIODE_MIN_V: f32 = 0.3;
pub const DIODE_MAX_V: f32 = 0.9;

/// The chain is stopped above these temperatures, in hundredths of °C.
pub const MAX_DIE_TEMP: i16 = 70_00;
pub const MAX_BOARD_TEMP: i16 = 75_00;
/// The fan keeps the hottest die at this temperature, and the board at
/// this one while no die is read, in hundredths of °C.
pub const FAN_TARGET_DIE: i16 = 55_00;
pub const FAN_TARGET_BOARD: i16 = 45_00;
/// The fan runs at full speed from these temperatures on, in hundredths of
/// °C.
pub const FAN_FULL_DIE: i16 = 65_00;
pub const FAN_FULL_BOARD: i16 = 70_00;
pub const FAN_FULL_VRM: i16 = 95_00;
/// The fan never runs slower than this, in percent.
pub const FAN_MIN_PCT: u8 = 30;
/// How long the chips may run without the temperature of each die.
pub const MAX_BLIND: Duration = Duration::from_secs(10);
/// The fan is stopped below this speed (a still one reads 480 RPM), after
/// this many readings in a row, one a second.
pub const FAN_STOPPED_RPM: u16 = 600;
pub const FAN_STOPPED_READS: u8 = 4;
/// How long the fan has to turn at full speed before the chips are powered.
pub const FAN_SPIN_UP: Duration = Duration::from_secs(3);
/// How often the sensors are read and the fan set.
pub const COOLING_PERIOD: Duration = Duration::from_secs(1);
