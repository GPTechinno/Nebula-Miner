//! The dies' temperatures: each chip's thermal diode, routed out by the
//! chip and selected by the expander's multiplexer onto the board's
//! constant current source, its voltage read by the ADS1115 (AIN0 − AIN1).
//!
//! At a constant current a diode's voltage falls as it warms, at a slope
//! set by how far it sits below silicon's band gap: each diode's voltage
//! is taken once against the board's sensor while the chips idle, and its
//! temperature follows from there.

use core::cell::Cell;

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::Timer;
use embedded_hal_async::i2c::I2c;

use crate::{
    board::{
        ADS1115, ADS1115_CONVERSION, ADS1115_CONVERT, ADS1115_VOLTS_PER_COUNT, ASIC_CNT,
        DIODE_MAX_V, DIODE_MIN_V, DIODE_SETTLE,
        expander::{TEMP_SELS, temp_sel},
    },
    bus::BoardI2c,
    expander,
};

/// The ADS1115's registers.
const CONVERSION: u8 = 0x00;
const CONFIG: u8 = 0x01;

/// Silicon's band gap extrapolated to 0 K, V: the lowest value a diode's
/// fits give, so the slope taken is the smallest and a die reads warmer
/// rather than cooler.
const BAND_GAP_V: f32 = 1.17;
/// The slope's part from the diode's saturation current's own temperature
/// dependence, (η − 1)·k/q with η = 4, V/K.
const CURVATURE_V_PER_K: f32 = 3.0 * 8.617e-5;
const ZERO_C_IN_K: f32 = 273.15;

/// A diode's voltage at a known temperature.
#[derive(Clone, Copy)]
struct Reference {
    volts: f32,
    celsius: f32,
}

impl Reference {
    /// How much the voltage falls per degree, V/K.
    fn slope(self) -> f32 {
        (BAND_GAP_V - self.volts) / (self.celsius + ZERO_C_IN_K) + CURVATURE_V_PER_K
    }

    /// The temperature at `volts`, °C.
    fn celsius(self, volts: f32) -> f32 {
        self.celsius + (self.volts - volts) / self.slope()
    }
}

static REFERENCES: Mutex<CriticalSectionRawMutex, Cell<[Option<Reference>; ASIC_CNT]>> =
    Mutex::new(Cell::new([None; ASIC_CNT]));

/// The chain task asks for the diodes to be taken against the board's
/// sensor now; the answer: each one was read.
pub static CALIBRATE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
pub static CALIBRATED: Signal<CriticalSectionRawMutex, bool> = Signal::new();

/// A colder board than the references' by this much, °C, gives new ones.
const COLDER_BY: f32 = 1.0;

/// The ADS1115 answers.
pub async fn present(i2c: &mut BoardI2c) -> bool {
    let mut config = [0u8; 2];
    i2c.write_read(ADS1115, &[CONFIG], &mut config)
        .await
        .is_ok()
}

/// Chip `chip`'s diode voltage, V, `None` when out of a diode's range
/// (not routed out, or the chip off).
async fn diode(i2c: &mut BoardI2c, chip: usize) -> Option<f32> {
    expander::set(i2c, TEMP_SELS, temp_sel(chip)).await.ok()?;
    Timer::after(DIODE_SETTLE).await;
    let [hi, lo] = ADS1115_CONVERT.to_be_bytes();
    i2c.write(ADS1115, &[CONFIG, hi, lo]).await.ok()?;
    Timer::after(ADS1115_CONVERSION).await;
    let mut raw = [0u8; 2];
    i2c.write_read(ADS1115, &[CONVERSION], &mut raw)
        .await
        .ok()?;
    let volts = f32::from(i16::from_be_bytes(raw)) * ADS1115_VOLTS_PER_COUNT;
    (DIODE_MIN_V..=DIODE_MAX_V)
        .contains(&volts)
        .then_some(volts)
}

/// Every diode's voltage, the multiplexer left with none selected.
async fn diodes(i2c: &mut BoardI2c) -> [Option<f32>; ASIC_CNT] {
    let mut volts = [None; ASIC_CNT];
    for (chip, v) in volts.iter_mut().enumerate() {
        *v = diode(i2c, chip).await;
    }
    let _ = expander::set(i2c, TEMP_SELS, 0).await;
    volts
}

/// Takes each diode's voltage as at `celsius`, unless references taken on a
/// board as cold or colder are kept: the colder the board, the nearer the
/// dies are to its sensor. Whether all were read.
pub async fn calibrate(i2c: &mut BoardI2c, celsius: f32) -> bool {
    let volts = diodes(i2c).await;
    if volts.iter().any(Option::is_none) {
        defmt::warn!("diodes unread: {=?}", volts.map(|v| v.is_some()));
        return false;
    }
    let kept = REFERENCES.lock(Cell::get);
    if let Some(coldest) = kept.iter().flatten().map(|r| r.celsius).reduce(f32::min)
        && kept.iter().all(Option::is_some)
        && celsius > coldest - COLDER_BY
    {
        defmt::info!(
            "diodes taken at {=f32} °C kept, the board at {=f32} °C",
            coldest,
            celsius
        );
        return true;
    }
    defmt::info!(
        "diodes at {=f32} °C: {=?} mV",
        celsius,
        volts.map(|v| v.map(|v| (v * 1000.0) as u16))
    );
    REFERENCES.lock(|r| r.set(volts.map(|v| v.map(|volts| Reference { volts, celsius }))));
    true
}

/// Each die's temperature, in hundredths of °C, once calibrated.
pub async fn read(i2c: &mut BoardI2c) -> [Option<i16>; ASIC_CNT] {
    let refs = REFERENCES.lock(Cell::get);
    if refs.iter().all(Option::is_none) {
        return [None; ASIC_CNT];
    }
    let volts = diodes(i2c).await;
    let mut temps = [None; ASIC_CNT];
    for (i, t) in temps.iter_mut().enumerate() {
        if let (Some(r), Some(v)) = (refs[i], volts[i]) {
            *t = Some((r.celsius(v) * 100.0) as i16);
        }
    }
    temps
}
