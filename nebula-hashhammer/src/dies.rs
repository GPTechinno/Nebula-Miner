//! The dies' temperatures, whichever sensor the board has: the v2's ADS1115
//! behind its multiplexer ([`Diodes`]), the v3's TMP468 ([`DiesV3`]).

use crate::{
    Module,
    board::{ASIC_MAX, Model},
    bus::{self, BusError, BusMutex},
    dies_v3::{self, DiesV3},
    diodes::{self, Calibration, Diodes},
    expander,
};

/// The board still answers on its bus.
pub async fn present<M: Module>(model: Model, bus: &'static BusMutex<M>) -> bool {
    bus::board_powered::<M>(bus).await
        && if model.is_v3() {
            dies_v3::present::<M>(bus).await
        } else {
            diodes::present::<M>(bus).await
        }
}

pub struct Dies<M: Module> {
    model: Option<Model>,
    diodes: Diodes<M>,
    v3: DiesV3<M>,
}

impl<M: Module> Dies<M> {
    /// `diodes` are left alone on a v3, whose expander has other signals on
    /// their selects.
    pub fn new(bus: &'static BusMutex<M>, diodes: Diodes<M>) -> Self {
        Self {
            model: None,
            diodes,
            v3: DiesV3::new(bus),
        }
    }

    pub async fn connect(&mut self, model: Model) -> Result<(), expander::Error<BusError<M>>> {
        self.model = Some(model);
        if model.is_v3() {
            self.v3.connect(model.asic_cnt()).await;
            Ok(())
        } else {
            self.diodes.connect().await
        }
    }

    fn is_v3(&self) -> bool {
        self.model.is_some_and(Model::is_v3)
    }

    /// Before the chips' supply; whether it may come.
    pub async fn prepare(&mut self) -> bool {
        match self.model {
            None => false,
            Some(m) if m.is_v3() => self.v3.disarm().await,
            Some(_) => true,
        }
    }

    /// The chips have no supply.
    pub async fn unpowered(&mut self) {
        if self.is_v3() {
            self.v3.unpowered().await;
        }
    }

    /// Readies the dies' readings, the chips set up and idle, the board at
    /// `celsius`.
    pub async fn calibrate(&mut self, celsius: f32) -> Calibration {
        if self.is_v3() {
            self.v3.arm(celsius).await
        } else {
            self.diodes.calibrate(celsius).await
        }
    }

    /// Each die's temperature, in hundredths of °C, once calibrated.
    pub async fn read(&mut self) -> [Option<i16>; ASIC_MAX] {
        if self.is_v3() {
            return self.v3.read().await;
        }
        let mut dies = [None; ASIC_MAX];
        for (die, t) in dies.iter_mut().zip(self.diodes.read().await) {
            *die = t;
        }
        dies
    }
}
