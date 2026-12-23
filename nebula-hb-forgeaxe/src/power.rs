//! The chips' supply: a TPS53647 on PMBus in VR12.0 VID mode, its ENABLE
//! pin (`PWR_EN`) and its power-good output (`VR_RDY`).

use embassy_rp::gpio::{Input, Output};
use embassy_time::{Duration, Instant, Timer, with_timeout};

use pmbus_adapter::PmbusAdaptor;
use smbus_adapter::SmbusAdaptor;
use tps53647::{ADDRESSES, DEVICE_CODE, Tps53647, VidTable};

use crate::{
    board::{
        EFFICIENCY_PCT, OT_FAULT_C, OT_WARN_C, PHASES, TPS53647, VIN_OV_FAULT_V, VOUT_MAX_MV,
        VOUT_PARK_MV, VR_RDY_TIMEOUT,
    },
    bus::{self, BoardI2c, BusMutex},
    supervisor,
};

/// How long the output has to reach its voltage.
const VOUT_TIMEOUT: Duration = Duration::from_secs(2);

pub type Error = tps53647::Error<<BoardI2c as embedded_hal_async::i2c::ErrorType>::Error>;

/// What the regulator measures.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub vin_mv: u32,
    pub vout_mv: u32,
    pub iout_ma: u32,
    /// What it takes from its input.
    pub power_mw: u32,
    /// Its highest current, 0 if it does not tell.
    pub imax_ma: u32,
}

pub struct Psu {
    tps: Tps53647<BoardI2c>,
    pwr_en: Output<'static>,
    vr_rdy: Input<'static>,
    /// Set up: VID table checked, phases and limits written.
    ready: bool,
    imax_ma: u32,
}

/// The regulator at `addr` on `bus`.
fn regulator(bus: &'static BusMutex, addr: u8) -> Tps53647<BoardI2c> {
    Tps53647::new(PmbusAdaptor::new(SmbusAdaptor::new(bus::device(bus))), addr)
}

/// The address the regulator answers VOUT_MODE at: the board's first, then
/// the others its address pins allow.
async fn find(bus: &'static BusMutex) -> Option<u8> {
    let others = ADDRESSES.iter().copied().filter(|&a| a != TPS53647);
    for addr in core::iter::once(TPS53647).chain(others) {
        if regulator(bus, addr).get_vout_mode().await.is_ok() {
            return Some(addr);
        }
    }
    None
}

impl Psu {
    /// The regulator off, at whichever address it answers.
    pub async fn new(
        bus: &'static BusMutex,
        mut pwr_en: Output<'static>,
        vr_rdy: Input<'static>,
    ) -> Self {
        pwr_en.set_low();
        let addr = match find(bus).await {
            Some(addr) => {
                if addr != TPS53647 {
                    defmt::warn!("TPS53647 at {=u8:#04x}, not {=u8:#04x}", addr, TPS53647);
                }
                addr
            }
            None => {
                defmt::warn!("no TPS53647");
                TPS53647
            }
        };
        Self {
            tps: regulator(bus, addr),
            pwr_en,
            vr_rdy,
            ready: false,
            imax_ma: 0,
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    /// Checks the regulator and writes its phases and limits, its output
    /// parked at the table's floor; starts the supervisor's heartbeat.
    pub async fn init(&mut self) -> Result<(), Error> {
        match self.tps.get_device_code().await {
            Ok(DEVICE_CODE) => {}
            Ok(code) => defmt::warn!("TPS53647: device code {=u16:#06x}", code),
            Err(e) => return Err(e),
        }
        let table = self.tps.init().await?;
        if table != VidTable::Vr12_0 {
            defmt::error!("TPS53647: not in VR12.0");
            return Err(tps53647::Error::InvalidData);
        }
        self.tps.set_phase_count(PHASES).await?;
        self.tps.set_vout_max(VOUT_MAX_MV).await?;
        self.tps.set_ot_fault_limit(OT_FAULT_C).await?;
        self.tps.set_ot_warn_limit(OT_WARN_C).await?;
        self.tps.set_vin_ov_fault_limit(VIN_OV_FAULT_V).await?;
        self.tps.set_vout(VOUT_PARK_MV).await?;
        self.tps.clear_faults().await?;
        self.imax_ma = u32::from(self.tps.get_imax().await.unwrap_or(0)) * 1000;
        self.ready = true;
        defmt::info!(
            "TPS53647 at {=u8:#04x} set up, {=u32} mA at most",
            self.tps.addr(),
            self.imax_ma
        );
        supervisor::start();
        Ok(())
    }

    /// Turns the output on after a heartbeat, sets it to `mv`, and waits for
    /// it to get there; returns the voltage set.
    pub async fn on(&mut self, mv: u16) -> Result<u16, Error> {
        if !supervisor::pulse_now().await {
            defmt::warn!("no heartbeat before the regulator's enable");
        }
        self.pwr_en.set_high();
        self.tps.turn_on().await?;
        let enabled = Instant::now();
        match with_timeout(VR_RDY_TIMEOUT, self.vr_rdy.wait_for_high()).await {
            Ok(()) => defmt::info!(
                "VR_RDY {=u64} us after the enable, {=u16} mV",
                enabled.elapsed().as_micros(),
                self.tps.read_vout().await?
            ),
            Err(_) => defmt::warn!(
                "VR_RDY low {=u64} ms after the enable",
                VR_RDY_TIMEOUT.as_millis()
            ),
        }
        // the output starts at VBOOT and stays there until a voltage is
        // written with it on
        let set = self.set(mv).await?;
        defmt::info!(
            "VDD {=u16} mV, VR_RDY {=bool}, status {}",
            set,
            self.vr_rdy.is_high(),
            defmt::Debug2Format(&self.tps.get_status_word().await)
        );
        Ok(set)
    }

    /// Sets the output, on, to `mv`, and waits for it to get there; returns
    /// the voltage set.
    pub async fn set(&mut self, mv: u16) -> Result<u16, Error> {
        let set = self.tps.set_vout(mv.min(VOUT_MAX_MV)).await?;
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
                return Err(tps53647::Error::InvalidData);
            }
        }
    }

    /// Turns the output off and parks it.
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
        let vout_mv = u32::from(vout);
        let iout_ma = (iout.max(0.0) * 1000.0) as u32;
        let out_mw = (u64::from(vout_mv) * u64::from(iout_ma) / 1000) as u32;
        Ok(Reading {
            vin_mv: (vin.max(0.0) * 1000.0) as u32,
            vout_mv,
            iout_ma,
            power_mw: out_mw * 100 / EFFICIENCY_PCT,
            imax_ma: self.imax_ma,
        })
    }
}
