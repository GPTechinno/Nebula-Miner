//! The chips' supply: a TPS53647 on PMBus in VID mode, enabled with the
//! chips' I/O supplies through the expander, which also reads its VR_RDY.
//! The fan goes to full speed before any of them comes on.

use embassy_time::{Duration, Instant, Timer};
use embedded_hal_async::i2c::I2c;
use pmbus_adapter::PmbusAdaptor;
use smbus_adapter::SmbusAdaptor;
use tps53647::{ADDRESSES, DEVICE_CODE, Tps53647};

use crate::{
    board::{
        EMC2301, OC_FAULT_OVER_IMAX, OC_WARN_OF_FAULT, OT_FAULT_C, OT_WARN_C, PHASES, TPS53647,
        VIN_OV_FAULT_V, VOUT_MAX_MV, VOUT_PARK_MV, VR_RDY_DELAY,
        expander::{BUCK_VR_RDY, POWER_ENABLE},
    },
    bus::{self, BoardI2c, BusMutex},
    expander,
};

/// How long the output has to reach its voltage.
const VOUT_TIMEOUT: Duration = Duration::from_secs(2);
/// An IMAX below this is not the board's: the limits are left alone.
const IMAX_MIN_A: u8 = 40;
/// The fan controller's fan 1 setting: full speed.
const FAN1_SETTING: u8 = 0x30;

pub type Error = tps53647::Error<<BoardI2c as embedded_hal_async::i2c::ErrorType>::Error>;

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
    /// The expander and the fan.
    io: BoardI2c,
    /// Set up: VID table checked, phases and limits written.
    ready: bool,
}

/// The address the regulator answers VOUT_MODE at: the board's first, then
/// the others its address pins allow.
async fn find(i2c: &mut BoardI2c) -> Option<u8> {
    let mut mode = [0u8];
    let others = ADDRESSES.iter().copied().filter(|&a| a != TPS53647);
    for addr in core::iter::once(TPS53647).chain(others) {
        if i2c.write_read(addr, &[0x20], &mut mode).await.is_ok() {
            return Some(addr);
        }
    }
    None
}

/// The regulator at `addr` on `bus`.
fn regulator(bus: &'static BusMutex, addr: u8) -> Tps53647<BoardI2c> {
    Tps53647::new(PmbusAdaptor::new(SmbusAdaptor::new(bus::device(bus))), addr)
}

impl Psu {
    pub fn new(bus: &'static BusMutex) -> Self {
        Self {
            bus,
            tps: regulator(bus, TPS53647),
            io: bus::device(bus),
            ready: false,
        }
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
    pub async fn init(&mut self) -> Result<(), Error> {
        let addr = match find(&mut self.io).await {
            Some(addr) => addr,
            None => {
                defmt::warn!("no TPS53647");
                return Err(tps53647::Error::InvalidData);
            }
        };
        if addr != TPS53647 {
            defmt::warn!("TPS53647 at {=u8:#04x}, not {=u8:#04x}", addr, TPS53647);
        }
        self.tps = regulator(self.bus, addr);
        match self.tps.get_device_code().await {
            Ok(DEVICE_CODE) => {}
            Ok(code) => defmt::warn!("TPS53647: device code {=u16:#06x}", code),
            Err(e) => return Err(e),
        }
        let table = self.tps.init().await?;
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
            "TPS53647 at {=u8:#04x} set up: {}, IMAX {=u8} A",
            self.tps.addr(),
            defmt::Debug2Format(&table),
            imax
        );
        Ok(())
    }

    /// The fan at full speed, the output set to `mv` and turned on with the
    /// chips' I/O supplies; waits for it to get there and returns the
    /// voltage set.
    pub async fn on(&mut self, mv: u16) -> Result<u16, Error> {
        self.io
            .write(EMC2301, &[FAN1_SETTING, 0xFF])
            .await
            .map_err(tps53647::Error::Bus)?;
        let set = self.tps.set_vout(mv.min(VOUT_MAX_MV)).await?;
        // the voltage it starts at, as the one it goes to
        self.tps.set_vboot(set).await?;
        expander::set(&mut self.io, POWER_ENABLE, POWER_ENABLE)
            .await
            .map_err(tps53647::Error::Bus)?;
        self.tps.turn_on().await?;
        Timer::after(VR_RDY_DELAY).await;
        match expander::inputs(&mut self.io).await {
            Ok(levels) if levels & BUCK_VR_RDY == 0 => defmt::warn!(
                "VR_RDY low {=u64} ms after the enable",
                VR_RDY_DELAY.as_millis()
            ),
            Ok(_) => {}
            Err(_) => defmt::warn!("expander unread"),
        }
        let deadline = Instant::now() + VOUT_TIMEOUT;
        loop {
            Timer::after_millis(20).await;
            let vout = self.tps.read_vout().await?;
            // within 5 %
            if u32::from(vout.abs_diff(set)) * 20 <= u32::from(set) {
                defmt::info!("VDD {=u16} mV", vout);
                return Ok(set);
            }
            if Instant::now() >= deadline {
                defmt::error!("VDD {=u16} mV, {=u16} mV asked", vout, set);
                return Err(tps53647::Error::InvalidData);
            }
        }
    }

    /// Turns the output and the chips' I/O supplies off, checks the
    /// expander dropped them, and parks the output.
    pub async fn off(&mut self) {
        if self.ready
            && let Err(e) = self.tps.turn_off().await
        {
            defmt::warn!("TPS53647 off: {}", defmt::Debug2Format(&e));
        }
        for _ in 0..3 {
            let cut = expander::set(&mut self.io, POWER_ENABLE, 0).await.is_ok()
                && expander::confirm_low(&mut self.io, POWER_ENABLE)
                    .await
                    .unwrap_or(false);
            if cut {
                break;
            }
            defmt::error!("supply enables not confirmed low");
            Timer::after_millis(10).await;
        }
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
