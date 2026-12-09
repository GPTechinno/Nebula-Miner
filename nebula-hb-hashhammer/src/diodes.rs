//! The dies' temperatures: each chip's thermal diode, routed out by the
//! chip and put on the board's constant current source by one of the
//! expander's four selects, its voltage read by the ADS1115 (`ads1x1x`,
//! AIN0 − AIN1).
//!
//! At a constant current a diode's voltage falls as it warms, at a slope
//! set by how far it sits below silicon's band gap: each diode's voltage
//! is taken once against the board's sensor while the chips idle, and its
//! temperature follows from there.

use core::cell::Cell;

use ads1x1x::{Ads1x1x, DataRate16Bit, FullScaleRange, TargetAddr, channel, ic, mode};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::Timer;

use crate::{
    board::{ADS1115_CONVERSION, ASIC_CNT, DIODE_MAX_V, DIODE_MIN_V, DIODE_SETTLE},
    bus::{self, BoardI2c, BusMutex},
    expander::{self, Output},
};

/// The ADS1115 at 0x4B (its ADDR pin on SCL).
const ADDRESS: TargetAddr = TargetAddr::Scl;
/// ±1.024 V full scale: the volts of one count.
const VOLTS_PER_COUNT: f32 = 1.024 / 32768.0;
/// Conversions a reading waits for before it gives up.
const CONVERSION_TRIES: usize = 5;

/// Silicon's band gap extrapolated to 0 K, V: the lowest value a diode's
/// fits give, so the slope taken is the smallest and a die reads warmer
/// rather than cooler.
const BAND_GAP_V: f32 = 1.17;
/// The slope's part from the diode's saturation current's own temperature
/// dependence, (η − 1)·k/q with η = 4, V/K.
const CURVATURE_V_PER_K: f32 = 3.0 * 8.617e-5;
const ZERO_C_IN_K: f32 = 273.15;

type Adc = Ads1x1x<BoardI2c, ic::Ads1115, ic::Resolution16Bit, mode::OneShot>;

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
pub async fn present(bus: &'static BusMutex) -> bool {
    Ads1x1x::new_ads1115(bus::device(bus), ADDRESS)
        .is_measurement_in_progress()
        .await
        .is_ok()
}

/// The multiplexer's selects and the ADC.
pub struct Diodes {
    bus: &'static BusMutex,
    selects: [Output; ASIC_CNT],
    adc: Adc,
}

impl Diodes {
    /// `selects[i]` puts chip `i`'s diode on the current source; they rest
    /// low.
    pub fn new(bus: &'static BusMutex, selects: [Output; ASIC_CNT]) -> Self {
        Self {
            bus,
            selects,
            adc: Ads1x1x::new_ads1115(bus::device(bus), ADDRESS),
        }
    }

    /// The board connected: no diode selected, the ADC at its range and
    /// rate.
    pub async fn connect(&mut self) -> Result<(), expander::Error> {
        for select in &mut self.selects {
            select.configure().await?;
        }
        if self.set_up_adc().await.is_err() {
            defmt::warn!("ADS1115 not set up");
        }
        Ok(())
    }

    async fn set_up_adc(
        &mut self,
    ) -> Result<(), ads1x1x::Error<<BoardI2c as embedded_hal_async::i2c::ErrorType>::Error>> {
        self.adc
            .set_full_scale_range(FullScaleRange::Within1_024V)
            .await?;
        self.adc.set_data_rate(DataRate16Bit::Sps128).await
    }

    /// Chip `chip`'s diode alone on the current source, or none.
    async fn select(&mut self, chip: Option<usize>) -> Result<(), expander::Error> {
        for (i, select) in self.selects.iter_mut().enumerate() {
            if Some(i) != chip {
                select.set(false).await?;
            }
        }
        if let Some(i) = chip {
            self.selects[i].set(true).await?;
        }
        Ok(())
    }

    /// A conversion started now. After a failure the driver is made anew:
    /// it would take a conversion it started for another chip for this
    /// one's.
    async fn convert(&mut self) -> Option<i16> {
        for _ in 0..CONVERSION_TRIES {
            match self.adc.read(channel::DifferentialA0A1).await {
                Ok(raw) => return Some(raw),
                Err(nb::Error::WouldBlock) => Timer::after(ADS1115_CONVERSION).await,
                Err(nb::Error::Other(_)) => break,
            }
        }
        self.adc = Ads1x1x::new_ads1115(bus::device(self.bus), ADDRESS);
        let _ = self.set_up_adc().await;
        None
    }

    /// Chip `chip`'s diode voltage, V, `None` when out of a diode's range
    /// (not routed out, or the chip off).
    async fn diode(&mut self, chip: usize) -> Option<f32> {
        self.select(Some(chip)).await.ok()?;
        Timer::after(DIODE_SETTLE).await;
        let volts = f32::from(self.convert().await?) * VOLTS_PER_COUNT;
        (DIODE_MIN_V..=DIODE_MAX_V)
            .contains(&volts)
            .then_some(volts)
    }

    /// Every diode's voltage, none left selected.
    async fn diodes(&mut self) -> [Option<f32>; ASIC_CNT] {
        let mut volts = [None; ASIC_CNT];
        for (chip, v) in volts.iter_mut().enumerate() {
            *v = self.diode(chip).await;
        }
        let _ = self.select(None).await;
        volts
    }

    /// Takes each diode's voltage as at `celsius`, unless references taken
    /// on a board as cold or colder are kept: the colder the board, the
    /// nearer the dies are to its sensor. Whether all were read.
    pub async fn calibrate(&mut self, celsius: f32) -> bool {
        let volts = self.diodes().await;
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
    pub async fn read(&mut self) -> [Option<i16>; ASIC_CNT] {
        let refs = REFERENCES.lock(Cell::get);
        if refs.iter().all(Option::is_none) {
            return [None; ASIC_CNT];
        }
        let volts = self.diodes().await;
        let mut temps = [None; ASIC_CNT];
        for (i, t) in temps.iter_mut().enumerate() {
            if let (Some(r), Some(v)) = (refs[i], volts[i]) {
                *t = Some((r.celsius(v) * 100.0) as i16);
            }
        }
        temps
    }
}
