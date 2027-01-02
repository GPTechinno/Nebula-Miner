//! The v2's dies' temperatures: each chip's thermal diode, routed out by the
//! chip and put on the board's constant current source by one of the
//! expander's four selects, its voltage read by the ADS1115 (`ads1x1x`,
//! AIN0 − AIN1).
//!
//! At a constant current a diode's voltage falls as it warms, at a slope
//! set by how far it sits below silicon's band gap: each diode's voltage
//! is taken once against the board's sensor while the chips idle, settled
//! at the board's temperature, and its temperature follows from there.

use core::cell::Cell;

use ads1x1x::{Ads1x1x, DataRate16Bit, FullScaleRange, TargetAddr, channel, ic, mode};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::{Duration, Instant, Timer};

use crate::{
    Module,
    board::{ADS1115_CONVERSION, DIODE_MAX_V, DIODE_MIN_V, DIODE_SETTLE},
    bus::{self, BoardI2c, BusError, BusMutex},
    expander::{self, Output},
};

/// The v2's chips.
const CHIPS: usize = 4;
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

type Adc<M> = Ads1x1x<BoardI2c<M>, ic::Ads1115, ic::Resolution16Bit, mode::OneShot>;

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

#[derive(Clone, Copy)]
struct References {
    chips: [Option<Reference>; CHIPS],
    /// Taken on dies settled at the board's temperature.
    settled: bool,
}

static REFERENCES: Mutex<CriticalSectionRawMutex, Cell<References>> =
    Mutex::new(Cell::new(References {
        chips: [None; CHIPS],
        settled: false,
    }));

/// The dies are settled once no diode's voltage moves by more than this, V
/// (half a degree), between two readings this far apart.
const STEADY_V: f32 = 0.001;
pub const STEADY_FOR: Duration = Duration::from_secs(3);
/// An older reading says nothing of now.
const STALE: Duration = Duration::from_secs(10);

/// What came of taking the diodes' references.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Calibration {
    /// A diode cannot be read.
    Unread,
    /// The dies still cool or warm toward the board's temperature: to ask
    /// again after [`STEADY_FOR`].
    Settling,
    Done,
}

/// A colder board than the references' by this much, °C, gives new ones.
const COLDER_BY: f32 = 1.0;

/// The ADS1115 answers.
pub async fn present<M: Module>(bus: &'static BusMutex<M>) -> bool {
    Ads1x1x::new_ads1115(bus::device::<M>(bus), ADDRESS)
        .is_measurement_in_progress()
        .await
        .is_ok()
}

/// The multiplexer's selects and the ADC.
pub struct Diodes<M: Module> {
    bus: &'static BusMutex<M>,
    selects: [Output<M>; CHIPS],
    adc: Adc<M>,
    /// The last voltages taken to calibrate, and when.
    last: Option<(Instant, [f32; CHIPS])>,
}

impl<M: Module> Diodes<M> {
    /// `selects[i]` puts chip `i`'s diode on the current source; they rest
    /// low.
    pub fn new(bus: &'static BusMutex<M>, selects: [Output<M>; CHIPS]) -> Self {
        Self {
            bus,
            selects,
            adc: Ads1x1x::new_ads1115(bus::device::<M>(bus), ADDRESS),
            last: None,
        }
    }

    /// The board connected: no diode selected, the ADC at its range and
    /// rate.
    pub async fn connect(&mut self) -> Result<(), expander::Error<BusError<M>>> {
        for select in &mut self.selects {
            select.configure().await?;
        }
        if self.set_up_adc().await.is_err() {
            defmt::warn!("ADS1115 not set up");
        }
        Ok(())
    }

    async fn set_up_adc(&mut self) -> Result<(), ads1x1x::Error<BusError<M>>> {
        self.adc
            .set_full_scale_range(FullScaleRange::Within1_024V)
            .await?;
        self.adc.set_data_rate(DataRate16Bit::Sps128).await
    }

    /// Chip `chip`'s diode alone on the current source, or none.
    async fn select(&mut self, chip: Option<usize>) -> Result<(), expander::Error<BusError<M>>> {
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
        self.adc = Ads1x1x::new_ads1115(bus::device::<M>(self.bus), ADDRESS);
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
    async fn diodes(&mut self) -> [Option<f32>; CHIPS] {
        let mut volts = [None; CHIPS];
        for (chip, v) in volts.iter_mut().enumerate() {
            *v = self.diode(chip).await;
        }
        let _ = self.select(None).await;
        volts
    }

    /// Takes each diode's voltage as at `celsius`, unless settled references
    /// taken on a board as cold or colder are kept: the colder the board,
    /// the nearer the dies are to its sensor. Dies still warm from their
    /// work would be read too cold ever after: until they settle, what is
    /// taken only serves for want of better.
    pub async fn calibrate(&mut self, celsius: f32) -> Calibration {
        let volts = self.diodes().await;
        let [Some(a), Some(b), Some(c), Some(d)] = volts else {
            defmt::warn!("diodes unread: {=?}", volts.map(|v| v.is_some()));
            return Calibration::Unread;
        };
        let volts = [a, b, c, d];
        let kept = REFERENCES.lock(Cell::get);
        let coldest = kept.chips.iter().flatten().map(|r| r.celsius);
        if kept.settled
            && let Some(coldest) = coldest.reduce(f32::min)
            && celsius > coldest - COLDER_BY
        {
            defmt::info!(
                "diodes taken at {=f32} °C kept, the board at {=f32} °C",
                coldest,
                celsius
            );
            return Calibration::Done;
        }
        let now = Instant::now();
        let steady = self.last.replace((now, volts)).is_some_and(|(at, before)| {
            (STEADY_FOR..STALE).contains(&(now - at))
                && volts
                    .iter()
                    .zip(before)
                    .all(|(v, before)| (v - before).abs() <= STEADY_V)
        });
        if steady || !kept.settled {
            REFERENCES.lock(|r| {
                r.set(References {
                    chips: volts.map(|volts| Some(Reference { volts, celsius })),
                    settled: steady,
                })
            });
        }
        let millivolts = volts.map(|v| (v * 1000.0) as u16);
        if steady {
            defmt::info!("diodes at {=f32} °C: {=?} mV", celsius, millivolts);
            Calibration::Done
        } else {
            defmt::info!("diodes settling at {=f32} °C: {=?} mV", celsius, millivolts);
            Calibration::Settling
        }
    }

    /// Each die's temperature, in hundredths of °C, once calibrated.
    pub async fn read(&mut self) -> [Option<i16>; CHIPS] {
        let refs = REFERENCES.lock(Cell::get).chips;
        if refs.iter().all(Option::is_none) {
            return [None; CHIPS];
        }
        let volts = self.diodes().await;
        let mut temps = [None; CHIPS];
        for (i, t) in temps.iter_mut().enumerate() {
            if let (Some(r), Some(v)) = (refs[i], volts[i]) {
                *t = Some((r.celsius(v) * 100.0) as i16);
            }
        }
        temps
    }
}
