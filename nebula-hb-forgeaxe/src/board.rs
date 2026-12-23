//! The Forge Axe: four BM1370 in parallel on UART1, their supply from a
//! three-phase TPS53647, the boards' sensors, fan controller, supervisor and
//! EEPROMs, all on I2C1.

use embassy_time::Duration;
use nebula_diag::{search::Steps, trial::Chips};
use nebula_hicd::{Envelope, Setting};

pub const BOARD: &str = "Forge Axe";
pub const ASIC: &str = "BM1370";
pub const ASIC_CNT: usize = 4;

/// The chain's own setting.
pub const NOMINAL: Setting = Setting {
    vdd_mv: 1150,
    freq_mhz: 600,
    die_target: FAN_TARGET_DIE,
};
/// Where the chips are set up, before they go to their setting.
pub const SETUP: Setting = Setting {
    freq_mhz: 100,
    ..NOMINAL
};

/// What the board is designed for, its regulator taking 12 V.
pub const ENVELOPE: Envelope = Envelope {
    freq_min_mhz: 100,
    freq_max_mhz: 700,
    vdd_min_mv: 700,
    vdd_max_mv: VOUT_MAX_MV,
    power_max_mw: 85_000,
    hashrate_max_ghs: 5_712,
};
/// How its diagnosis goes through it.
pub const DIAG_STEPS: Steps = Steps {
    freq_mhz: 50,
    freq_first_mhz: 400,
    vdd_start_mv: SETUP.vdd_mv,
    vdd_step_mv: 10,
    vdd_drop_mv: 50,
    vdd_margin_mv: 10,
    die_target: FAN_TARGET_DIE,
    die_target_max: FAN_FULL_DIE - 2_00,
};
/// A BM1370: a counter for each of its four hash domains, 2040 small cores.
pub const CHIPS: Chips = Chips {
    domains: 4,
    ghs_per_mhz: 2.04,
};
/// The chips' ticket difficulty in a diagnosis: hardly any nonce, their
/// counters telling what they do.
pub const DIAG_TICKET: u32 = 8192;
/// How often in a row the chips may fail to set up in a diagnosis.
pub const SETUP_RETRIES: u8 = 2;
/// A diagnosis goes no further under this input, or over this share of the
/// regulator's highest current.
pub const VIN_MIN_MV: u32 = 11_400;
pub const IOUT_MAX_PCT: u32 = 90;
/// The regulator's efficiency, percent, which gives the input power from the
/// output's: the regulator's own reading of it stays 9 to 10 W over the output
/// from 20 to 27 W, more than it can lose.
pub const EFFICIENCY_PCT: u32 = 90;
/// How long the chain runs at a setting before its power is compared to the
/// one allowed, and before its chips' counters are looked at.
pub const TRIM_PERIOD: Duration = Duration::from_secs(30);
pub const HEALTH_PERIOD: Duration = Duration::from_secs(60);

/// I2C addresses on I2C1.
/// The supervisor, an SLG46826 that holds the board in reset without a
/// heartbeat: its control code, its registers at 0x08 and its EEPROM block,
/// the PSU board's record, at 0x0B.
pub const SLG46826: u8 = 1;
/// The fan controller, two fans.
pub const EMC2302: u8 = 0x2E;
// The hashboard's TMP102 at 0x48 (its address pin low), the PSU board's at
// 0x49 (high).
/// Its local channel and the dies of chips 0 to 3 on remote channels 1 to 4.
pub const TMP464: u8 = 0x4A;
/// The control board's EEPROM.
pub const EEPROM_CB: u8 = 0x50;
/// The front panel's EEPROM.
pub const EEPROM_FP: u8 = 0x51;
/// The hashboard's EEPROM.
pub const EEPROM_HB: u8 = 0x57;
/// The chips' supply.
pub const TPS53647: u8 = 0x71;

/// The I2C bus runs at 100 kHz.
pub const I2C_HZ: u32 = 100_000;

/// The chips' serial line at reset, and once set up (25 MHz / (8 × 6)).
pub const ASIC_BAUDRATE: u32 = 115_200;
pub const ASIC_FAST_BAUDRATE: u32 = 520_833;

/// The regulator's phases.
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
/// How long the chips stay in reset once their supply is up, then how long
/// they get before their first command.
pub const RESET_HOLD: Duration = Duration::from_secs(5);
/// The chip is reset, which turns the chips' supply off, when the cooling
/// task stops for this long, or the chain task for MAX_CHAIN_SILENCE more.
pub const WATCHDOG: Duration = Duration::from_secs(4);
pub const MAX_CHAIN_SILENCE: Duration = Duration::from_secs(6);

/// How often the chips are reset and asked for before giving up.
pub const RESET_ATTEMPTS: usize = 3;
pub const RESET_PULSE: Duration = Duration::from_millis(100);

/// How long VR_RDY has to rise after the regulator is enabled.
pub const VR_RDY_TIMEOUT: Duration = Duration::from_millis(100);

/// The supervisor's heartbeat: its virtual inputs' register, set to 1 for
/// this long, this often.
pub const HEARTBEAT_REG: usize = 0x7A;
pub const HEARTBEAT_HIGH: Duration = Duration::from_millis(100);
pub const HEARTBEAT_PERIOD: Duration = Duration::from_secs(5);

/// The chain is stopped above these temperatures, in hundredths of °C.
pub const MAX_DIE_TEMP: i16 = 85_00;
pub const MAX_BOARD_TEMP: i16 = 75_00;
/// A diagnosis goes no further from these temperatures on, in hundredths of
/// °C.
pub const NEAR_DIE_TEMP: i16 = 80_00;
pub const NEAR_BOARD_TEMP: i16 = 71_00;
/// The fan keeps the hottest hashboard reading and the hottest die under
/// these temperatures, in hundredths of °C, the die's unless a setting has
/// its own.
pub const FAN_TARGET_BOARD: i16 = 47_00;
pub const FAN_TARGET_DIE: i16 = 70_00;
/// The fans run at full speed from these temperatures on, in hundredths of
/// °C.
pub const FAN_FULL_DIE: i16 = 75_00;
pub const FAN_FULL_BOARD: i16 = 70_00;
/// The fans never run slower than this, in percent.
pub const FAN_MIN_PCT: u8 = 20;
/// The board's fan, the EMC2302's other channel having none, and the speed
/// below which it is stopped: a still fan reads 480 RPM.
pub const FAN: u16 = 1;
pub const FAN_STOPPED_RPM: u16 = 600;
/// How many readings in a row, one a second, before the chips go off.
pub const FAN_STOPPED_READS: u8 = 4;
/// How long the dies' sensor has to answer once the chips' supply is up,
/// before the chips leave reset.
pub const DIE_SENSOR_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the chips may run without any die's temperature: they route
/// their diodes out once set up.
pub const MAX_BLIND: Duration = Duration::from_secs(10);
/// How often the sensors are read and the fans set.
pub const COOLING_PERIOD: Duration = Duration::from_secs(1);
