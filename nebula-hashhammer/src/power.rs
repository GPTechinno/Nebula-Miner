//! The chips' supply: a TPS53647 on PMBus in VID mode (`tps53647`), enabled
//! with the chips' I/O supplies through two of the expander's outputs; a
//! third pin of the expander reads its VR_RDY. A v3 has the regulator's
//! enable and its VR_RDY the other way round from a v2.

use embassy_time::{Duration, Instant, Timer};
use pmbus_adapter::PmbusAdaptor;
use smbus_adapter::SmbusAdaptor;
use tps53647::{ADDRESSES, DEVICE_CODE, Tps53647};

use crate::{
    Module,
    board::{
        EFFICIENCY_PCT, Model, OC_FAULT_OVER_IMAX, OC_WARN_OF_FAULT, OT_FAULT_C, OT_WARN_C,
        TPS53647, VIN_OV_FAULT_V, VOUT_MAX_MV, VOUT_PARK_MV, VR_RDY_TIMEOUT,
    },
    bus::{self, BoardI2c, BusError, BusMutex},
    expander::{self, Output},
};

/// How long the output has to reach its voltage.
const VOUT_TIMEOUT: Duration = Duration::from_secs(2);
/// An IMAX below this is not the board's: the limits are left alone.
const IMAX_MIN_A: u8 = 40;

// the fields are read through Debug, in the logs
#[allow(dead_code)]
#[derive(Debug)]
pub enum Error<E> {
    Regulator(tps53647::Error<E>),
    Expander(expander::Error<E>),
    /// No regulator answers, or no board was connected.
    Absent,
    /// VR_RDY did not rise.
    NotReady,
    /// The output did not reach its voltage.
    Vout,
}

impl<E> From<tps53647::Error<E>> for Error<E> {
    fn from(e: tps53647::Error<E>) -> Self {
        Self::Regulator(e)
    }
}

impl<E> From<expander::Error<E>> for Error<E> {
    fn from(e: expander::Error<E>) -> Self {
        Self::Expander(e)
    }
}

/// What the regulator measures.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub vin_mv: u32,
    pub vout_mv: u32,
    pub iout_ma: u32,
    /// What the chips take from the 12 V.
    pub power_mw: u32,
    /// Hundredths of °C.
    pub temp: Option<i16>,
}

pub struct Psu<M: Module> {
    bus: &'static BusMutex<M>,
    tps: Tps53647<BoardI2c<M>>,
    /// The chips' I/O supplies' enable.
    io_enable: Output<M>,
    /// The regulator's enable on a v2, its VR_RDY on a v3.
    p16: Output<M>,
    /// The other way round.
    p17: Output<M>,
    model: Option<Model>,
    /// Set up: VID table checked, phases and limits written.
    ready: bool,
}

/// The address the regulator answers VOUT_MODE at: the board's first, then
/// the others its address pins allow.
async fn find<M: Module>(bus: &'static BusMutex<M>) -> Option<u8> {
    let others = ADDRESSES.iter().copied().filter(|&a| a != TPS53647);
    for addr in core::iter::once(TPS53647).chain(others) {
        if regulator::<M>(bus, addr).get_vout_mode().await.is_ok() {
            return Some(addr);
        }
    }
    None
}

/// The regulator at `addr` on `bus`.
fn regulator<M: Module>(bus: &'static BusMutex<M>, addr: u8) -> Tps53647<BoardI2c<M>> {
    Tps53647::new(
        PmbusAdaptor::new(SmbusAdaptor::new(bus::device::<M>(bus))),
        addr,
    )
}

impl<M: Module> Psu<M> {
    /// The expander's P15, P16 and P17, which rest low.
    pub fn new(
        bus: &'static BusMutex<M>,
        io_enable: Output<M>,
        p16: Output<M>,
        p17: Output<M>,
    ) -> Self {
        Self {
            bus,
            tps: regulator::<M>(bus, TPS53647),
            io_enable,
            p16,
            p17,
            model: None,
            ready: false,
        }
    }

    /// The regulator's enable, and its VR_RDY.
    fn buck(&mut self) -> (&mut Output<M>, &mut Output<M>) {
        if self.model.is_some_and(Model::is_v3) {
            (&mut self.p17, &mut self.p16)
        } else {
            (&mut self.p16, &mut self.p17)
        }
    }

    /// The board connected: its enables driven low.
    pub async fn connect(&mut self, model: Model) -> Result<(), expander::Error<BusError<M>>> {
        self.model = Some(model);
        self.disable().await
    }

    /// The enables driven low, level and direction.
    async fn disable(&mut self) -> Result<(), expander::Error<BusError<M>>> {
        self.buck().0.configure().await?;
        self.io_enable.configure().await
    }

    /// The regulator holds its output up, or does not tell.
    pub async fn output_up(&mut self) -> bool {
        self.buck().1.is_high().await.unwrap_or(true)
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The board went away: set up again next time.
    pub fn forget(&mut self) {
        self.ready = false;
    }

    /// Finds and checks the regulator and writes its phases and limits, its
    /// output parked at the table's floor.
    pub async fn init(&mut self) -> Result<(), Error<BusError<M>>> {
        let Some(model) = self.model else {
            return Err(Error::Absent);
        };
        let Some(addr) = find::<M>(self.bus).await else {
            defmt::warn!("no TPS53647");
            return Err(Error::Absent);
        };
        if addr != TPS53647 {
            defmt::warn!("TPS53647 at {=u8:#04x}, not {=u8:#04x}", addr, TPS53647);
        }
        self.tps = regulator::<M>(self.bus, addr);
        match self.tps.get_device_code().await? {
            DEVICE_CODE => {}
            code => defmt::warn!("TPS53647: device code {=u16:#06x}", code),
        }
        let table = self.tps.init().await?;
        let vboot = self.tps.get_vboot().await?;
        self.tps.set_phase_count(model.phases()).await?;
        if let Some(imax) = model.imax() {
            self.tps.set_imax(imax).await?;
        }
        self.tps.set_vout_max(VOUT_MAX_MV).await?;
        self.tps.set_ot_fault_limit(OT_FAULT_C).await?;
        self.tps.set_ot_warn_limit(OT_WARN_C).await?;
        self.tps.set_vin_ov_fault_limit(VIN_OV_FAULT_V).await?;
        let imax = self.tps.get_imax().await?;
        if imax >= IMAX_MIN_A {
            let fault = (f32::from(imax) * OC_FAULT_OVER_IMAX).min(model.oc_fault_max());
            self.tps.set_iout_oc_fault_limit(fault).await?;
            self.tps
                .set_iout_oc_warn_limit(fault * OC_WARN_OF_FAULT)
                .await?;
        } else {
            defmt::warn!("TPS53647: IMAX {=u8} A, limits left alone", imax);
        }
        self.tps.set_vout(VOUT_PARK_MV).await?;
        self.tps.clear_faults().await?;
        self.ready = true;
        defmt::info!(
            "TPS53647 at {=u8:#04x} set up: {}, boot voltage {=u16} mV, IMAX {=u8} A",
            self.tps.addr(),
            defmt::Debug2Format(&table),
            vboot,
            imax
        );
        Ok(())
    }

    /// The output turned on with the chips' I/O supplies, at `mv`; returns
    /// the voltage set.
    pub async fn on(&mut self, mv: u16) -> Result<u16, Error<BusError<M>>> {
        let mv = mv.min(VOUT_MAX_MV);
        // it starts at its boot voltage, whatever its output's command
        self.tps.set_vboot(mv).await?;
        self.io_enable.set(true).await?;
        self.buck().0.set(true).await?;
        self.tps.turn_on().await?;
        let enabled = Instant::now();
        while !self.buck().1.is_high().await.unwrap_or(false) {
            if enabled.elapsed() > VR_RDY_TIMEOUT {
                defmt::error!(
                    "VR_RDY low {=u64} ms after the enable, {=?} mV, status {}",
                    VR_RDY_TIMEOUT.as_millis(),
                    self.tps.read_vout().await.ok(),
                    defmt::Debug2Format(&self.tps.get_status_word().await)
                );
                return Err(Error::NotReady);
            }
            Timer::after_millis(1).await;
        }
        // and stays there until a voltage is written with it on
        let set = self.set(mv).await?;
        defmt::info!(
            "VDD {=u16} mV, status {}",
            set,
            defmt::Debug2Format(&self.tps.get_status_word().await)
        );
        Ok(set)
    }

    /// Sets the output, on, to `mv`, and waits for it to get there; returns
    /// the voltage set.
    async fn set(&mut self, mv: u16) -> Result<u16, Error<BusError<M>>> {
        let set = self.tps.set_vout(mv).await?;
        let deadline = Instant::now() + VOUT_TIMEOUT;
        loop {
            Timer::after_millis(20).await;
            let vout = self.tps.read_vout().await?;
            // within 5 %
            if u32::from(vout.abs_diff(set)) * 20 <= u32::from(set) {
                return Ok(set);
            }
            if Instant::now() >= deadline {
                defmt::error!("VDD {=u16} mV, {=u16} mV asked", vout, set);
                return Err(Error::Vout);
            }
        }
    }

    /// Turns the output and the chips' I/O supplies off, their enables then
    /// driven low again (level and direction, in case the expander lost
    /// them), and parks the output.
    pub async fn off(&mut self) -> Result<(), expander::Error<BusError<M>>> {
        if self.ready
            && let Err(e) = self.tps.turn_off().await
        {
            defmt::warn!("TPS53647 off: {}", defmt::Debug2Format(&e));
        }
        if self.buck().0.set(false).await.is_err() || self.io_enable.set(false).await.is_err() {
            defmt::error!("supply enables not driven low");
        }
        self.disable().await?;
        if self.ready {
            let _ = self.tps.set_vout(VOUT_PARK_MV).await;
        }
        Ok(())
    }

    pub async fn read(&mut self) -> Result<Reading, Error<BusError<M>>> {
        let vin = self.tps.read_vin().await?;
        let vout_mv = u32::from(self.tps.read_vout().await?);
        let iout = self.tps.read_iout().await?;
        let temp = self.tps.read_temperature().await.ok();
        let iout_ma = (iout.max(0.0) * 1000.0) as u32;
        let out_mw = (u64::from(vout_mv) * u64::from(iout_ma) / 1000) as u32;
        Ok(Reading {
            vin_mv: (vin.max(0.0) * 1000.0) as u32,
            vout_mv,
            iout_ma,
            power_mw: out_mw * 100 / EFFICIENCY_PCT,
            temp: temp.map(|t| (t * 100.0) as i16),
        })
    }
}
