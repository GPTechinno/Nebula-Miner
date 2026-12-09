//! The chips' supplies: the core supply from a TPS53647 on PMBus in VID
//! mode (`tps53647`), enabled by PWR_EN, its VR_RDY read back; the I/O
//! supplies' LDOs enabled by LDO_EN. Also what tells revision 7, whose
//! TPS546 (`tps546`) this firmware does not drive.

use embassy_rp::gpio::{Input, Output};
use embassy_time::{Duration, Instant, Timer};
use pmbus_adapter::PmbusAdaptor;
use smbus_adapter::SmbusAdaptor;
use tps546::Tps546;
use tps53647::{DEVICE_CODE, Tps53647};

use crate::{
    board::{
        IMAX_A, IO_SETTLE, OC_FAULT_OVER_IMAX, OC_WARN_OF_FAULT, OFF_SETTLE, OT_FAULT_C, OT_WARN_C,
        PHASES, TPS546, TPS53647, VIN_MAX_V, VIN_MIN_V, VIN_OV_FAULT_V, VOUT_MAX_MV, VOUT_PARK_MV,
        VR_RDY_DELAY,
    },
    bus::{self, BoardI2c, BusMutex},
};

/// How long the output has to reach its voltage.
const VOUT_TIMEOUT: Duration = Duration::from_secs(2);

type RegulatorError = tps53647::Error<<BoardI2c as embedded_hal_async::i2c::ErrorType>::Error>;

// the fields are read through Debug, in the logs
#[allow(dead_code)]
#[derive(Debug)]
pub enum Error {
    Regulator(RegulatorError),
    /// The input is not a 12 V one, mV.
    Vin(u32),
    /// The output did not reach its voltage.
    Vout,
}

impl From<RegulatorError> for Error {
    fn from(e: RegulatorError) -> Self {
        Self::Regulator(e)
    }
}

/// What the regulator measures.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub vin_mv: u32,
    pub vout_mv: u32,
    pub iout_ma: u32,
    /// Hundredths of °C.
    pub temp: Option<i16>,
}

pub struct Psu {
    bus: &'static BusMutex,
    tps: Tps53647<BoardI2c>,
    /// The regulator's enable, the I/O supplies' enable, both resting low.
    pwr_en: Output<'static>,
    ldo_en: Output<'static>,
    vr_rdy: Input<'static>,
    /// Set up: VID table read, IMAX, phases and limits written.
    ready: bool,
}

/// The regulator on `bus`.
fn regulator(bus: &'static BusMutex) -> Tps53647<BoardI2c> {
    Tps53647::new(
        PmbusAdaptor::new(SmbusAdaptor::new(bus::device(bus))),
        TPS53647,
    )
}

impl Psu {
    pub fn new(
        bus: &'static BusMutex,
        pwr_en: Output<'static>,
        ldo_en: Output<'static>,
        vr_rdy: Input<'static>,
    ) -> Self {
        Self {
            bus,
            tps: regulator(bus),
            pwr_en,
            ldo_en,
            vr_rdy,
            ready: false,
        }
    }

    /// The regulator answers: the board has its 12 V.
    pub async fn present(&mut self) -> bool {
        self.tps.get_vout_mode().await.is_ok()
    }

    /// A TPS546 answers in the regulator's place: revision 7. Its device ID.
    pub async fn tps546(&mut self) -> Option<[u8; 6]> {
        let pmbus = PmbusAdaptor::new(SmbusAdaptor::new(bus::device(self.bus)));
        let id = Tps546::new(pmbus, TPS546).get_ic_device_id().await.ok()?;
        let mut out = [0u8; 6];
        for (o, b) in out.iter_mut().zip(id.iter()) {
            *o = *b;
        }
        Some(out)
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The board lost its 12 V: set up again next time.
    pub fn forget(&mut self) {
        self.ready = false;
        self.tps = regulator(self.bus);
    }

    /// Checks the regulator and writes its IMAX, phases and limits, its
    /// output parked at the table's floor.
    pub async fn init(&mut self) -> Result<(), Error> {
        match self.tps.get_device_code().await? {
            DEVICE_CODE => {}
            code => defmt::warn!("TPS53647: device code {=u16:#06x}", code),
        }
        let table = self.tps.init().await?;
        self.tps.set_imax(IMAX_A).await?;
        self.tps.set_phase_count(PHASES).await?;
        self.tps.set_vout_max(VOUT_MAX_MV).await?;
        self.tps.set_ot_fault_limit(OT_FAULT_C).await?;
        self.tps.set_ot_warn_limit(OT_WARN_C).await?;
        self.tps.set_vin_ov_fault_limit(VIN_OV_FAULT_V).await?;
        let fault = f32::from(IMAX_A) * OC_FAULT_OVER_IMAX;
        self.tps.set_iout_oc_fault_limit(fault).await?;
        self.tps
            .set_iout_oc_warn_limit(fault * OC_WARN_OF_FAULT)
            .await?;
        self.tps.set_vout(VOUT_PARK_MV).await?;
        self.tps.clear_faults().await?;
        self.ready = true;
        defmt::info!(
            "TPS53647 set up: {}, IMAX {=u8} A",
            defmt::Debug2Format(&table),
            IMAX_A
        );
        Ok(())
    }

    /// Every enable low, then the I/O supplies up.
    pub async fn io_on(&mut self) {
        self.pwr_en.set_low();
        self.ldo_en.set_low();
        Timer::after(OFF_SETTLE).await;
        self.ldo_en.set_high();
        Timer::after(IO_SETTLE).await;
    }

    /// The I/O supplies down.
    pub fn io_off(&mut self) {
        self.ldo_en.set_low();
    }

    /// The input, checked to be a 12 V one.
    pub async fn check_vin(&mut self) -> Result<(), Error> {
        let vin = self.tps.read_vin().await?;
        if (VIN_MIN_V..=VIN_MAX_V).contains(&vin) {
            Ok(())
        } else {
            Err(Error::Vin((vin.max(0.0) * 1000.0) as u32))
        }
    }

    /// The output set to `mv` (at most VOUT_MAX) and enabled; waits for
    /// VR_RDY and for the output to get there, and returns the voltage set.
    pub async fn on(&mut self, mv: u16) -> Result<u16, Error> {
        let set = self.tps.set_vout(mv.min(VOUT_MAX_MV)).await?;
        // the voltage it starts at, as the one it goes to
        self.tps.set_vboot(set).await?;
        self.pwr_en.set_high();
        self.tps.turn_on().await?;
        Timer::after(VR_RDY_DELAY).await;
        if self.vr_rdy.is_low() {
            defmt::warn!(
                "VR_RDY low {=u64} ms after the enable",
                VR_RDY_DELAY.as_millis()
            );
        }
        self.settle(set).await?;
        Ok(set)
    }

    /// The output moved to `mv` (at most VOUT_MAX) while on; waits for it to
    /// get there and returns the voltage set.
    pub async fn set(&mut self, mv: u16) -> Result<u16, Error> {
        let set = self.tps.set_vout(mv.min(VOUT_MAX_MV)).await?;
        self.settle(set).await?;
        Ok(set)
    }

    /// Waits for the output to be within 5 % of `set`.
    async fn settle(&mut self, set: u16) -> Result<(), Error> {
        let deadline = Instant::now() + VOUT_TIMEOUT;
        loop {
            Timer::after_millis(20).await;
            let vout = self.tps.read_vout().await?;
            if u32::from(vout.abs_diff(set)) * 20 <= u32::from(set) {
                defmt::info!("VDD {=u16} mV", vout);
                return Ok(());
            }
            if Instant::now() >= deadline {
                defmt::error!("VDD {=u16} mV, {=u16} mV asked", vout, set);
                return Err(Error::Vout);
            }
        }
    }

    /// The output off and its enable low, the output parked.
    pub async fn off(&mut self) {
        if self.ready
            && let Err(e) = self.tps.turn_off().await
        {
            defmt::warn!("TPS53647 off: {}", defmt::Debug2Format(&e));
        }
        self.pwr_en.set_low();
        if self.ready {
            let _ = self.tps.set_vout(VOUT_PARK_MV).await;
        }
    }

    pub async fn read(&mut self) -> Result<Reading, Error> {
        let vin = self.tps.read_vin().await?;
        let vout = self.tps.read_vout().await?;
        let iout = self.tps.read_iout().await?;
        let temp = self.tps.read_temperature().await.ok();
        Ok(Reading {
            vin_mv: (vin.max(0.0) * 1000.0) as u32,
            vout_mv: u32::from(vout),
            iout_ma: (iout.max(0.0) * 1000.0) as u32,
            temp: temp.map(|t| (t * 100.0) as i16),
        })
    }
}
