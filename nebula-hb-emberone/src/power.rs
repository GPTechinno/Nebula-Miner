//! The chain's regulator, a TPS546D24A over PMBus (`tps546`), and the
//! board's temperature sensors, a TMP1075 (`tmp1075`) and a TMP451 with a
//! chip's diode on its remote channel (`tmp451`).

use pmbus_adapter::{PmbusAdaptor, StatusWord};
use smbus_adapter::SmbusAdaptor;
use tmp451::{AsyncTMP451, Continuous, RangeStandard};
use tmp1075::Tmp1075;
use tps546::{Operation, Tps546};

use crate::{
    board::{TMP451, TMP1075, TPS546},
    bus::{self, BoardI2c, BusMutex},
};

/// The IC_DEVICE_ID of a TPS546D24A.
const DEVICE_ID: [u8; 6] = [0x54, 0x49, 0x54, 0x6D, 0x24, 0x41];
/// OPERATION: on, and off.
const ON: u8 = 0x80;
const OFF: u8 = 0x00;
/// VOUT_SCALE_LOOP for the chain's voltage: the reference DAC reaches 0.75 V,
/// so up to 6 V out, where its pins leave it at 0.5 (up to 1.4 V).
const SCALE_LOOP: f32 = 0.125;

pub type Error = <BoardI2c as embedded_hal_async::i2c::ErrorType>::Error;

/// What the regulator measures.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub vin_mv: u32,
    pub vout_mv: u32,
    pub iout_ma: u32,
    pub on: bool,
}

pub struct Psu {
    tps: Tps546<BoardI2c>,
    /// Its VOUT_MODE read.
    found: bool,
}

impl Psu {
    pub fn new(bus: &'static BusMutex) -> Self {
        let pmbus = PmbusAdaptor::new(SmbusAdaptor::new(bus::device(bus)));
        Self {
            tps: Tps546::new(pmbus, TPS546),
            found: false,
        }
    }

    pub fn found(&self) -> bool {
        self.found
    }

    /// Checks the regulator is there and takes its VOUT_MODE.
    pub async fn probe(&mut self) -> Result<(), Error> {
        let id = self.tps.get_ic_device_id().await?;
        if id.as_slice() != DEVICE_ID {
            defmt::warn!("TPS546: unexpected IC_DEVICE_ID {=[u8]:02x}", id.as_slice());
        }
        self.tps.init().await?;
        self.found = true;
        Ok(())
    }

    /// Sets the output to `mv` within 10 % below and above, and turns it on;
    /// called while EN/UVLO is low: the divider is taken only while the
    /// converter is off.
    pub async fn on(&mut self, mv: u16) -> Result<(), Error> {
        let volts = f32::from(mv) / 1000.0;
        self.tps.clear_faults().await?;
        self.tps.set_vout_scale_loop(SCALE_LOOP).await?;
        self.tps.set_vout_max(volts * 1.1).await?;
        self.tps.set_vout_command(volts).await?;
        self.tps.set_vout_min(volts * 0.9).await?;
        self.tps.set_operation(Operation::from_raw(ON)).await
    }

    pub async fn off(&mut self) -> Result<(), Error> {
        self.tps.set_operation(Operation::from_raw(OFF)).await
    }

    pub async fn read(&mut self) -> Result<Reading, Error> {
        let vin = self.tps.read_vin().await?;
        let vout = self.tps.read_vout().await?;
        let iout = self.tps.read_iout().await?;
        let status = self.tps.get_status_word().await?;
        Ok(Reading {
            vin_mv: (vin.max(0.0) * 1000.0) as u32,
            vout_mv: (vout.max(0.0) * 1000.0) as u32,
            iout_ma: (iout.max(0.0) * 1000.0) as u32,
            on: !status.contains(StatusWord::OFF),
        })
    }
}

/// The two temperature sensors.
pub struct Sensors {
    bus: &'static BusMutex,
    tmp1075: Tmp1075<BoardI2c>,
    /// Once its product ID was read.
    tmp451: Option<AsyncTMP451<BoardI2c, RangeStandard, Continuous>>,
}

impl Sensors {
    pub fn new(bus: &'static BusMutex) -> Self {
        Self {
            bus,
            tmp1075: Tmp1075::with_address(TMP1075, bus::device(bus)),
            tmp451: None,
        }
    }

    /// The TMP1075's temperature, in hundredths of °C.
    pub async fn left(&mut self) -> Option<i16> {
        let t = self.tmp1075.get_temperature_float().await.ok()?;
        Some((t * 100.0) as i16)
    }

    /// The TMP451's local temperature and its remote diode's (`None` when
    /// the diode is open), in hundredths of °C.
    pub async fn right(&mut self) -> Option<(i16, Option<i16>)> {
        if self.tmp451.is_none() {
            self.tmp451 = AsyncTMP451::with_address(bus::device(self.bus), TMP451)
                .await
                .ok();
        }
        let tmp451 = self.tmp451.as_mut()?;
        let local = tmp451.precise_local_temp().await.ok()?;
        let remote = tmp451.precise_remote_temp().await.ok()?;
        let open = tmp451.status().await.ok()?.open;
        let centi = |t: f32| (t * 100.0) as i16;
        Some((centi(local), (!open).then_some(centi(remote))))
    }
}
