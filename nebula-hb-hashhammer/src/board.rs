//! The HashHammer 4x70 v2: four BM1370 in parallel behind a level shifter,
//! their supply from a three-phase TPS53647, an I2C expander for the
//! supplies' enables, the dies' diode multiplexer and the LEDs, an ADS1115
//! reading the selected die's diode, a TMP1075 and an EMC2301 fan
//! controller. The RP2040 sits where the board's 40-pin module goes (J200).
//!
//! | Signal       | J200 | RP2040 |
//! |--------------|------|--------|
//! | chain TX     | 18   | GPIO8 (UART1 TX) |
//! | chain RX     | 16   | GPIO9 (UART1 RX) |
//! | chips' reset | 19   | GPIO10, active low |
//! | VLS_OE       | 40   | GPIO11, the level shifter's enable |
//! | SEL          | 33   | GPIO12, the board's bus from this module |
//! | SR_CLK       | 29   | GPIO13, the board-select token's clock |
//! | SR_DAT       | 31   | GPIO14, the token |
//! | BUTTON       | 13   | GPIO15, high when pressed |
//! | I2C SDA      | 27   | GPIO2 (I2C1 SDA) |
//! | I2C SCL      | 28   | GPIO3 (I2C1 SCL) |
//!
//! The RP2040 is powered by the USB host, not by the board: the board's
//! 3.3 V shows on the I2C lines, pulled up by 100 kΩ, and nothing else is
//! driven high while it is off.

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
/// The dies' diode, through the expander's multiplexer.
pub const ADS1115: u8 = 0x4B;
/// The chips' supply.
pub const TPS53647: u8 = 0x71;

/// The I2C bus runs slowly: its pull-ups are 100 kΩ.
pub const I2C_HZ: u32 = 50_000;

/// The chips' serial line at reset, and once set up (25 MHz / (8 × 6)).
pub const ASIC_BAUDRATE: u32 = 115_200;
pub const ASIC_FAST_BAUDRATE: u32 = 520_833;

/// The expander's pins, bit `8 × port + pin` of its 16-bit ports.
pub mod expander {
    /// Inputs (the button on pin 2 unused): the alerts, active low, and
    /// the regulator's power good.
    pub const FAN_ALERT: u16 = 1 << 7;
    pub const TEMP_ALERT: u16 = 1 << 12;
    pub const BUCK_VR_RDY: u16 = 1 << 15;
    /// Outputs: the four LEDs, lit low.
    pub const LED1: u16 = 1 << 3;
    pub const LED2: u16 = 1 << 4;
    pub const LED3: u16 = 1 << 5;
    pub const LED4: u16 = 1 << 6;
    pub const LEDS: u16 = LED1 | LED2 | LED3 | LED4;
    /// Outputs: chip `i`'s diode on the ADS1115 (`TEMP_SENS_SEL_1` is chip 0).
    pub const fn temp_sel(i: usize) -> u16 {
        1 << (8 + i)
    }
    pub const TEMP_SELS: u16 = 0x0F00;
    /// Outputs: the chips' I/O supplies, and the regulator's enable.
    pub const IO_ENABLE: u16 = 1 << 13;
    pub const BUCK_ENABLE: u16 = 1 << 14;
    pub const POWER_ENABLE: u16 = IO_ENABLE | BUCK_ENABLE;
    /// Every output, the others being inputs.
    pub const OUTPUTS: u16 = LEDS | TEMP_SELS | POWER_ENABLE;
    /// The level of each output until told otherwise: LEDs off, nothing
    /// selected, everything off.
    pub const SAFE: u16 = LEDS;
}

/// The regulator's phases: three power stages.
pub const PHASES: tps53647::PhaseCount = tps53647::PhaseCount::Three;
/// The highest supply the chips get, mV.
pub const VOUT_MAX_MV: u16 = 1300;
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
/// How long VR_RDY has after the regulator is enabled.
pub const VR_RDY_DELAY: Duration = Duration::from_millis(10);

/// The token's clock: each level held this long.
pub const TOKEN_HALF_PERIOD: Duration = Duration::from_micros(50);
/// Clock pulses that empty the boards' token ring.
pub const TOKEN_RING_CLEAR: usize = 256;

/// The ADS1115's single conversion of AIN0 − AIN1 at ±1.024 V, 128
/// samples a second, the comparator off.
pub const ADS1115_CONVERT: u16 = 0x8783;
/// One conversion's time, with margin.
pub const ADS1115_CONVERSION: Duration = Duration::from_millis(10);
/// The diode multiplexer's settling time.
pub const DIODE_SETTLE: Duration = Duration::from_millis(5);
/// The volts of one count at ±1.024 V.
pub const ADS1115_VOLTS_PER_COUNT: f32 = 1.024 / 32768.0;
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
/// How often the sensors are read and the fan set.
pub const COOLING_PERIOD: Duration = Duration::from_secs(1);
