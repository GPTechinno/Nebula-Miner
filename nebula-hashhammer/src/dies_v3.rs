//! The v3's dies' temperatures: a TMP468, driven by the `tmp464` crate, on every
//! chip's thermal diode once the chip routes it out. Above its limits it
//! lights the board's yellow and red LEDs, nothing more: its THERM2 pulls the
//! regulator's enable down, not low enough to turn it off. Only the module
//! stops a chain that is too hot.
//!
//! A diode reads anything while its chip has no supply, and for a moment
//! after: the limits are set once every die reads right, and lifted before
//! the next start, for the regulator's enable to rise in full.

use tmp464::{AsyncTMP464, Channel, Channels, Model as Sensor, Temperature};

use crate::{
    Module,
    board::{ASIC_MAX, DIE_ALARM_C, DIE_CHANNELS, DIE_OFFSET_C, DIE_WARN_C, TMP468},
    bus::{self, BoardI2c, BusError, BusMutex},
    diodes::Calibration,
};

type Error<M> = tmp464::Error<BusError<M>>;

/// A die reading less, °C, has its diode shorted or not routed out. However
/// high, a reading counts: as a die too hot.
const COLDEST: f32 = -40.0;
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
    /// Every die read right the last time.
    right: bool,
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
            right: false,
            wrong: 0,
            off: 0,
        }
    }

    fn channels(&self) -> &'static [Channel] {
        &DIE_CHANNELS[..self.chips]
    }

    /// A board of `chips` chips connected: the channels of its dies alone
    /// converted, their offset taken off, no limit set.
    pub async fn connect(&mut self, chips: usize) {
        self.chips = chips;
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
        for &channel in self.channels() {
            dev.set_offset(channel, Temperature::from_celsius(DIE_OFFSET_C))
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
        self.right = false;
        self.wrong = 0;
        if self.dev.is_none() {
            self.connect(self.chips).await;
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

    /// Each die's temperature, °C.
    async fn celsius(&mut self) -> [Option<f32>; ASIC_MAX] {
        let mut dies = [None; ASIC_MAX];
        let channels = self.channels();
        let Some(dev) = self.dev.as_mut() else {
            return dies;
        };
        let (Ok(temps), Ok(open)) = (dev.temperatures().await, dev.open_status().await) else {
            return dies;
        };
        for (die, &channel) in dies.iter_mut().zip(channels) {
            *die = temps
                .get(channel)
                .filter(|_| !open.contains(channel))
                .map(Temperature::celsius)
                .filter(|&t| t >= COLDEST);
        }
        dies
    }

    /// The chips set up and idle: sets the limits once every die reads
    /// right twice.
    pub async fn arm(&mut self) -> Calibration {
        let dies = self.celsius().await;
        let right = dies[..self.chips]
            .iter()
            .all(|t| t.is_some_and(|t| t < DIE_WARN_C));
        if !right {
            defmt::warn!("dies at {=?} °C", dies);
            self.right = false;
            self.wrong += 1;
            return if self.wrong >= WRONG_MOST {
                Calibration::Unread
            } else {
                Calibration::Settling
            };
        }
        self.wrong = 0;
        if !core::mem::replace(&mut self.right, true) {
            return Calibration::Settling;
        }
        match self
            .limit(
                Temperature::from_celsius(DIE_WARN_C),
                Temperature::from_celsius(DIE_ALARM_C),
            )
            .await
        {
            Ok(()) => {
                defmt::info!("dies at {=?} °C", dies);
                self.armed = true;
                self.off = 0;
                Calibration::Done
            }
            Err(e) => {
                defmt::error!("TMP468: limits not set: {}", defmt::Debug2Format(&e));
                Calibration::Unread
            }
        }
    }

    /// Each die's temperature, in hundredths of °C, once they read right.
    pub async fn read(&mut self) -> [Option<i16>; ASIC_MAX] {
        if !self.armed {
            return [None; ASIC_MAX];
        }
        self.celsius()
            .await
            .map(|t| t.map(|celsius| (celsius * 100.0) as i16))
    }
}
