//! The HashHammer: BM1370s in parallel behind a level shifter, their supply
//! from a TPS53647, an I2C expander for the supplies' enables and the LEDs, a
//! sensor on the dies' diodes, a TMP1075 and an EMC2301 fan controller. Three
//! boards ([`Model`]):
//!
//! - the 4x70 v2: four chips, three phases, an ADS1115 reading the diode a
//!   multiplexer selects;
//! - the 4x70 v3 and the 8x70 v3: four or eight chips on the same board, two
//!   or four phases, a TMP468 on every diode.
//!
//! The module that drives it sits in its 40-pin connector:
//!
//! | Signal       | J200, v2 | J200, v3 |
//! |--------------|------|------|
//! | chain TX, to the chips | 18 | 18 |
//! | chain RX, from the chips | 16 | 16 |
//! | chips' reset, active low | 19 | 12 |
//! | VLS_OE, the level shifter's enable | 40 | none: always on |
//! | BI, the chain's busy input, low | none | 11 |
//! | SEL, the board's bus from this module | 33 | 33 |
//! | SR_CLK, the board-select token's clock | 29 | 29 |
//! | SR_DAT, the token | 31 | 31 |
//! | BUTTON, high when pressed (unused) | 13 | 13 |
//! | I2C SDA | 27 | 27 |
//! | I2C SCL | 28 | 28 |
//!
//! One line of the module serves both: VLS_OE on a v2 (wired to 40), the
//! chips' reset on a v3 (wired to 12).
//!
//! The module is not powered by the board: the board's 3.3 V shows on the
//! I2C lines, pulled up by the board alone, and nothing is driven high into
//! it while it is off. The supplies' enables are the expander's, on the
//! board's own 3.3 V: they keep their level when the module restarts or goes
//! away.

use embassy_time::Duration;
use tmp464::Channel;
use tps53647::PhaseCount;

/// The boards this crate knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, defmt::Format)]
pub enum Model {
    X4V2,
    X4V3,
    X8V3,
}

/// The chips of the largest board.
pub const ASIC_MAX: usize = 8;

impl Model {
    pub const fn name(self) -> &'static str {
        match self {
            Self::X4V2 => "HashHammer 4x70 v2",
            Self::X4V3 => "HashHammer 4x70 v3",
            Self::X8V3 => "HashHammer 8x70 v3",
        }
    }

    pub const fn is_v3(self) -> bool {
        matches!(self, Self::X4V3 | Self::X8V3)
    }

    pub const fn asic_cnt(self) -> usize {
        match self {
            Self::X4V2 | Self::X4V3 => 4,
            Self::X8V3 => 8,
        }
    }

    /// The regulator's phases: its power stages.
    pub const fn phases(self) -> PhaseCount {
        match self {
            Self::X4V2 => PhaseCount::Three,
            Self::X4V3 => PhaseCount::Two,
            Self::X8V3 => PhaseCount::Four,
        }
    }

    /// The output over-current fault never goes above this, A: 60 A for each
    /// power stage.
    pub const fn oc_fault_max(self) -> f32 {
        match self {
            Self::X4V2 => 180.0,
            Self::X4V3 => 120.0,
            Self::X8V3 => 240.0,
        }
    }

    /// The regulator's IMAX to set, A; `None`: as its memory has it.
    pub const fn imax(self) -> Option<u8> {
        match self {
            Self::X4V2 => None,
            Self::X4V3 => Some(126),
            Self::X8V3 => Some(199),
        }
    }

    /// The fan never runs slower than this, in percent: the v3's turns at
    /// 1900 RPM at most, too near [`FAN_STOPPED_RPM`] any slower.
    pub const fn fan_min_pct(self) -> u8 {
        if self.is_v3() { 40 } else { 30 }
    }
}

/// A board not identified yet.
pub const BOARD: &str = "HashHammer";
pub const ASIC: &str = "BM1370";

/// The chain's own supply and frequency.
pub const VDD_MV: u16 = 1150;
pub const FREQ_MHZ: u16 = 600;

/// I2C addresses on the board's bus.
/// The I/O expander.
pub const TCA9535: u8 = 0x20;
/// The fan controller, one fan.
pub const EMC2301: u8 = 0x2F;
/// The v3's die sensor.
pub const TMP468: u8 = 0x48;
/// The board's temperature.
pub const TMP1075: u8 = 0x4A;
// The v2's ADS1115 reading the dies' diodes at 0x4B (its ADDR pin on SCL).
/// The chips' supply.
pub const TPS53647: u8 = 0x71;

/// The I2C bus runs slowly: the v2's pull-ups are 100 kΩ.
pub const I2C_HZ: u32 = 50_000;

/// The chips' serial line at reset, and once set up (25 MHz / (8 × 6)).
pub const ASIC_BAUDRATE: u32 = 115_200;
pub const ASIC_FAST_BAUDRATE: u32 = 520_833;

// The expander's pins (`pinN` of `pca9555`, N = 8 × port + pin), on both: P02
// a button (unused), P03 and up the LEDs (lit low: four on the v2, two on the
// v3, P05 and P06 unconnected), P07 the fan controller's alert (active low),
// P15 the chips' I/O supplies' enable. On the v2: P10 to P13 chip 0 to 3's
// diode on the ADS1115, P14 the TMP1075's alert (active low), P16 the
// regulator's enable, P17 its VR_RDY. On the v3: P10 high with eight chips,
// low with four, P13 another button, never to be driven, P14 unconnected, P16
// the regulator's VR_RDY, P17 its enable.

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

/// The TMP468's channel on each chip's diode, in the chain's order.
pub const DIE_CHANNELS: [Channel; ASIC_MAX] = [
    Channel::Remote8,
    Channel::Remote5,
    Channel::Remote4,
    Channel::Remote1,
    Channel::Remote7,
    Channel::Remote6,
    Channel::Remote3,
    Channel::Remote2,
];
/// A BM1370's diode reads too warm on a TMP468, each chip by its own amount,
/// taken while the chips idle; a diode out of this range, °C, is a faulty one.
pub const DIE_OVER_C: core::ops::RangeInclusive<f32> = 10.0..=40.0;
/// What is taken off at most, °C, until the dies settle.
pub const DIE_OVER_DEFAULT_C: f32 = 20.0;
/// An idle die is a little warmer than the sensor it is taken against: taken
/// this much warmer, °C, so that it reads warmer than it is rather than
/// cooler.
pub const DIE_IDLE_RISE_C: f32 = 3.0;
/// The board's two sensors further apart than this, °C: the board has not
/// settled.
pub const BOARD_GAP_C: f32 = 4.0;
/// The v3's red LED lights above this, °C. Nothing on the board turns the
/// regulator off for a hot die: the module alone does, at [`MAX_DIE_TEMP`].
pub const DIE_ALARM_C: f32 = 75.0;
/// The v3's yellow LED lights above this, °C.
pub const DIE_WARN_C: f32 = 65.0;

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
