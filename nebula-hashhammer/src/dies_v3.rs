//! The v3's dies' temperatures: a TMP468, driven by the `tmp464` crate, on every
//! chip's thermal diode once the chip routes it out. Above its limits it
//! lights the board's yellow and red LEDs, nothing more: its THERM2 pulls the
//! regulator's enable down, not low enough to turn it off. Only the module
//! stops a chain that is too hot.
//!
//! Each diode reads too warm by its own amount: it is taken once against the
//! TMP468's own sensor while the chips idle, settled at the board's
//! temperature, and the TMP468 takes it off from there.
//!
//! A diode reads anything while its chip has no supply, and for a moment
//! after: the limits are set once every die reads right, and lifted before
//! the next start, for the regulator's enable to rise in full.

use embassy_time::{Duration, Instant};
use tmp464::{AsyncTMP464, Channel, Channels, Model as Sensor, Temperature};

use crate::{
    Module,
    board::{
        ASIC_MAX, BOARD_GAP_C, DIE_ALARM_C, DIE_CHANNELS, DIE_IDLE_RISE_C, DIE_OVER_C,
        DIE_OVER_DEFAULT_C, DIE_WARN_C, TMP468,
    },
    bus::{self, BoardI2c, BusError, BusMutex},
    diodes::{Calibration, STEADY_FOR},
};

type Error<M> = tmp464::Error<BusError<M>>;

/// A die reading less, °C, has its diode shorted or not routed out. However
/// high, a reading counts: as a die too hot.
const COLDEST: f32 = -40.0;
/// The dies are settled once none moves against the board by more than this,
/// °C, between two readings [`STEADY_FOR`] apart.
const STEADY_C: f32 = 0.25;
/// An older reading says nothing of now.
const STALE: Duration = Duration::from_secs(10);
/// A colder board than the dies were taken on by this much, °C, has them
/// taken again: the colder the board, the nearer the dies are to its sensor.
const COLDER_BY: f32 = 1.0;
/// Readings in a row with a die missing, or too hot for an idle chip, before
/// the dies are given up.
const WRONG_MOST: u8 = 3;
/// Cooling periods without supply before the limits are lifted: the
/// regulator's enable is low by then.
const OFF_PERIODS: u8 = 3;

/// The TMP468 answers, and not a TMP464.
pub async fn present<M: Module>(bus: &'static BusMutex<M>) -> bool {
    AsyncTMP464::with_address(bus::device::<M>(bus), TMP468)
        .await
        .is_ok_and(|t| t.model() == Sensor::Tmp468)
}

pub struct DiesV3<M: Module> {
    bus: &'static BusMutex<M>,
    dev: Option<AsyncTMP464<BoardI2c<M>>>,
    /// The chips of the board, the first channels of [`DIE_CHANNELS`].
    chips: usize,
    armed: bool,
    /// What the TMP468 takes off each die, °C.
    over: [f32; ASIC_MAX],
    /// The board's temperature, °C, when the settled dies were taken.
    taken_at: Option<f32>,
    /// How much warmer than the board each die read the last time, and when.
    last: Option<(Instant, [f32; ASIC_MAX])>,
    wrong: u8,
    off: u8,
}

impl<M: Module> DiesV3<M> {
    pub fn new(bus: &'static BusMutex<M>) -> Self {
        Self {
            bus,
            dev: None,
            chips: 0,
            armed: false,
            over: [DIE_OVER_DEFAULT_C; ASIC_MAX],
            taken_at: None,
            last: None,
            wrong: 0,
            off: 0,
        }
    }

    fn channels(&self) -> &'static [Channel] {
        &DIE_CHANNELS[..self.chips]
    }

    /// A board of `chips` chips connected, maybe another than the last: its
    /// dies to be taken.
    pub async fn connect(&mut self, chips: usize) {
        self.chips = chips;
        self.over = [DIE_OVER_DEFAULT_C; ASIC_MAX];
        self.taken_at = None;
        self.find().await;
    }

    /// The TMP468 set up: the channels of the board's dies alone converted,
    /// no limit set.
    async fn find(&mut self) {
        self.dev = None;
        if let Err(e) = self.set_up().await {
            defmt::warn!("TMP468 not set up: {}", defmt::Debug2Format(&e));
            self.dev = None;
        }
    }

    async fn set_up(&mut self) -> Result<(), Error<M>> {
        let mut dev = AsyncTMP464::with_address(bus::device::<M>(self.bus), TMP468).await?;
        dev.unlock().await?;
        let mut enabled = Channels::from(Channel::Local);
        for (&channel, &over) in self.channels().iter().zip(&self.over) {
            dev.set_offset(channel, Temperature::from_celsius(-over))
                .await?;
            enabled = enabled.with(channel);
        }
        dev.set_enabled_channels(enabled).await?;
        self.dev = Some(dev);
        self.limit(Temperature::THERM_DISABLED, Temperature::THERM_DISABLED)
            .await?;
        self.armed = false;
        Ok(())
    }

    /// Each die's limits, for the two LEDs.
    async fn limit(&mut self, warn: Temperature, alarm: Temperature) -> Result<(), Error<M>> {
        let channels = self.channels();
        let Some(dev) = self.dev.as_mut() else {
            return Err(tmp464::Error::InvalidID);
        };
        for &channel in channels {
            dev.set_therm_limit(channel, warn).await?;
            dev.set_therm2_limit(channel, alarm).await?;
        }
        Ok(())
    }

    /// Before the chips' supply: the limits lifted; whether they are.
    pub async fn disarm(&mut self) -> bool {
        self.last = None;
        self.wrong = 0;
        if self.dev.is_none() {
            self.find().await;
            return self.dev.is_some();
        }
        // whatever this firmware believes of it
        self.armed = false;
        match self
            .limit(Temperature::THERM_DISABLED, Temperature::THERM_DISABLED)
            .await
        {
            Ok(()) => true,
            Err(e) => {
                defmt::error!("TMP468: limits not lifted: {}", defmt::Debug2Format(&e));
                self.dev = None;
                false
            }
        }
    }

    /// The chips have no supply for another cooling period.
    pub async fn unpowered(&mut self) {
        if !self.armed {
            return;
        }
        self.off += 1;
        if self.off >= OFF_PERIODS {
            self.disarm().await;
        }
    }

    /// Each die's temperature and the TMP468's own, °C.
    async fn celsius(&mut self) -> ([Option<f32>; ASIC_MAX], f32) {
        let mut dies = [None; ASIC_MAX];
        let channels = self.channels();
        let Some(dev) = self.dev.as_mut() else {
            return (dies, 0.0);
        };
        let (Ok(temps), Ok(open)) = (dev.temperatures().await, dev.open_status().await) else {
            return (dies, 0.0);
        };
        for (die, &channel) in dies.iter_mut().zip(channels) {
            *die = temps
                .get(channel)
                .filter(|_| !open.contains(channel))
                .map(Temperature::celsius)
                .filter(|&t| t >= COLDEST);
        }
        (dies, temps.local().celsius())
    }

    /// The chips set up and idle, the board's other sensor at `celsius`:
    /// takes the dies, unless taken settled on a board as cold or colder,
    /// and sets their limits. Until they settle, still warm from their work,
    /// no more than the default is taken off.
    pub async fn arm(&mut self, celsius: f32) -> Calibration {
        let (dies, board) = self.celsius().await;
        let dies = &dies[..self.chips];
        if !dies.iter().all(|t| t.is_some_and(|t| t < DIE_WARN_C)) {
            defmt::warn!("dies at {=[?]} °C", dies);
            self.last = None;
            return self.wrong();
        }
        let mut settled = true;
        if self.taken_at.is_none_or(|taken| board <= taken - COLDER_BY) {
            let mut over = [0.0; ASIC_MAX];
            for ((over, die), taken_off) in over.iter_mut().zip(dies).zip(&self.over) {
                *over = die.unwrap_or_default() + taken_off - board;
            }
            let now = Instant::now();
            let steady = (celsius - board).abs() <= BOARD_GAP_C
                && self.last.replace((now, over)).is_some_and(|(at, before)| {
                    (STEADY_FOR..STALE).contains(&(now - at))
                        && over
                            .iter()
                            .zip(before)
                            .all(|(o, before)| (o - before).abs() <= STEADY_C)
                });
            let over = &over[..self.chips];
            if steady && !over.iter().all(|o| DIE_OVER_C.contains(o)) {
                defmt::error!("a faulty diode: dies {=[?]} °C over the board's", over);
                return Calibration::Unread;
            }
            // settled ones are kept until others are
            if steady || self.taken_at.is_none() {
                let most = if steady { f32::MAX } else { DIE_OVER_DEFAULT_C };
                for (taken_off, over) in self.over.iter_mut().zip(over) {
                    *taken_off = (over - DIE_IDLE_RISE_C).clamp(0.0, most);
                }
            }
            settled = steady;
            if steady {
                self.taken_at = Some(board);
                defmt::info!("dies taken at {=f32} °C: {=[?]} °C over", board, over);
            } else {
                defmt::info!("dies settling at {=f32} °C: {=[?]} °C over", board, over);
            }
        }
        self.wrong = 0;
        if let Err(e) = self.apply().await {
            defmt::error!("TMP468 not written: {}", defmt::Debug2Format(&e));
            return Calibration::Unread;
        }
        self.armed = true;
        self.off = 0;
        if settled {
            Calibration::Done
        } else {
            Calibration::Settling
        }
    }

    /// The dies read wrong: once more, or once too often.
    fn wrong(&mut self) -> Calibration {
        self.wrong += 1;
        if self.wrong >= WRONG_MOST {
            Calibration::Unread
        } else {
            Calibration::Settling
        }
    }

    /// Writes what is taken off each die, and the limits.
    async fn apply(&mut self) -> Result<(), Error<M>> {
        let channels = self.channels();
        let Some(dev) = self.dev.as_mut() else {
            return Err(tmp464::Error::InvalidID);
        };
        for (&channel, &over) in channels.iter().zip(&self.over) {
            dev.set_offset(channel, Temperature::from_celsius(-over))
                .await?;
        }
        self.limit(
            Temperature::from_celsius(DIE_WARN_C),
            Temperature::from_celsius(DIE_ALARM_C),
        )
        .await
    }

    /// Each die's temperature, in hundredths of °C, once they read right.
    pub async fn read(&mut self) -> [Option<i16>; ASIC_MAX] {
        if !self.armed {
            return [None; ASIC_MAX];
        }
        self.celsius()
            .await
            .0
            .map(|t| t.map(|celsius| (celsius * 100.0) as i16))
    }
}
