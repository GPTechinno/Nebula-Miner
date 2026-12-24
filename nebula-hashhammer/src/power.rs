//! The chips' supply: a TPS53647 on PMBus in VID mode (`tps53647`), enabled
//! with the chips' I/O supplies through two of the expander's outputs; a
//! third pin of the expander reads its VR_RDY.

use embassy_time::{Duration, Instant, Timer};
use pmbus_adapter::PmbusAdaptor;
use smbus_adapter::SmbusAdaptor;
use tps53647::{ADDRESSES, DEVICE_CODE, Tps53647};

use crate::{
    Module,
    board::{
        EFFICIENCY_PCT, OC_FAULT_OVER_IMAX, OC_WARN_OF_FAULT, OT_FAULT_C, OT_WARN_C, PHASES,
        TPS53647, VIN_OV_FAULT_V, VOUT_MAX_MV, VOUT_PARK_MV, VR_RDY_TIMEOUT,
    },
    bus::{self, BoardI2c, BusError, BusMutex},
    expander::{self, Input, Output},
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
    /// No regulator answers.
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
    /// The chips' I/O supplies' enable, and the regulator's.
    io_enable: Output<M>,
    buck_enable: Output<M>,
    vr_rdy: Input<M>,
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
    /// `io_enable` and `buck_enable` rest low.
    pub fn new(
        bus: &'static BusMutex<M>,
        io_enable: Output<M>,
        buck_enable: Output<M>,
        vr_rdy: Input<M>,
    ) -> Self {
        Self {
            bus,
            tps: regulator::<M>(bus, TPS53647),
            io_enable,
            buck_enable,
            vr_rdy,
            ready: false,
        }
    }

    /// The board connected: its enables driven low.
    pub async fn connect(&mut self) -> Result<(), expander::Error<BusError<M>>> {
        self.buck_enable.configure().await?;
        self.io_enable.configure().await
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
        self.tps.set_phase_count(PHASES).await?;
        self.tps.set_vout_max(VOUT_MAX_MV).await?;
        self.tps.set_ot_fault_limit(OT_FAULT_C).await?;
        self.tps.set_ot_warn_limit(OT_WARN_C).await?;
        self.tps.set_vin_ov_fault_limit(VIN_OV_FAULT_V).await?;
        let imax = self.tps.get_imax().await?;
        if imax >= IMAX_MIN_A {
            let fault = f32::from(imax) * OC_FAULT_OVER_IMAX;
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
        self.buck_enable.set(true).await?;
        self.tps.turn_on().await?;
        let enabled = Instant::now();
        while !self.vr_rdy.is_high().await.unwrap_or(false) {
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
        if self.buck_enable.set(false).await.is_err() || self.io_enable.set(false).await.is_err() {
            defmt::error!("supply enables not driven low");
        }
        self.connect().await?;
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
