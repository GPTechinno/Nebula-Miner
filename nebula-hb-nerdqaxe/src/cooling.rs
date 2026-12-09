//! The cooling task: every second it reads the board's two sensors (two
//! TMP1075, `tmp1075`, by the chips and by the regulator) into the status
//! with the hottest die the chain task read, sets both fans (an EMC2302,
//! `emc230x`) from the hottest die, or from the board while no die is
//! read, and flags an overheat that stops the chain. The RP2040's own LED
//! blinks while the task runs.

use embassy_rp::gpio::Output as Gpio;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embassy_time::Ticker;
use emc230x::{Emc230x, FanSelect};
use tmp1075::Tmp1075;

use crate::{
    board::{
        COOLING_PERIOD, EMC2302, FAN_FULL_BOARD, FAN_FULL_DIE, FAN_FULL_VRM, FAN_MIN_PCT,
        FAN_TARGET_BOARD, FAN_TARGET_DIE, MAX_BOARD_TEMP, MAX_DIE_TEMP, MAX_VRM_TEMP,
        TMP1075_BOARD, TMP1075_VRM,
    },
    bus::{self, BoardI2c, BusMutex},
    status,
};

/// The board's two fans.
const FANS: [FanSelect; 2] = [FanSelect(1), FanSelect(2)];
/// Gains in percent of duty per °C and per °C·s, temperatures being in
/// hundredths of °C.
const KP: i32 = 5;
const KI_PER_100: i32 = 15;
/// Hundredths of °C below the limits at which an overheat is over.
const COOL_MARGIN: i16 = 5_00;

/// The fan controller, once found; the chain task sets it to full speed
/// before the supplies come up.
static CONTROLLER: Mutex<CriticalSectionRawMutex, Option<Emc230x<BoardI2c>>> = Mutex::new(None);

/// Finds the fan controller.
async fn find_controller(bus: &'static BusMutex) {
    let found = match Emc230x::new(bus::device(bus), EMC2302).await {
        Ok(dev) => Some(dev),
        Err(e) => {
            defmt::warn!("no EMC2302: {}", defmt::Debug2Format(&e));
            None
        }
    };
    *CONTROLLER.lock().await = found;
}

/// Both fans at full speed; whether they were set.
pub async fn full_speed(bus: &'static BusMutex) -> bool {
    if CONTROLLER.lock().await.is_none() {
        find_controller(bus).await;
    }
    match CONTROLLER.lock().await.as_mut() {
        Some(dev) => {
            let mut ok = true;
            for fan in FANS {
                ok &= dev.set_duty_cycle(fan, 100).await.is_ok();
            }
            ok
        }
        None => false,
    }
}

/// A TMP1075's temperature, in hundredths of °C.
async fn temperature(sensor: &mut Tmp1075<BoardI2c>) -> Option<i16> {
    let t = sensor.get_temperature_float().await.ok()?;
    Some((t * 100.0) as i16)
}

struct Regulator {
    duty: u8,
    integral: i32,
}

impl Regulator {
    /// The duty for `err` hundredths of °C over the target.
    fn regulate(&mut self, err: i32, dt_s: i32) -> u8 {
        let floor = i32::from(FAN_MIN_PCT);
        // the integral alone spans the floor to full speed
        self.integral =
            (self.integral + err * KI_PER_100 * dt_s / 100).clamp(0, (100 - floor) * 100);
        let pct = floor + (err * KP + self.integral) / 100;
        pct.clamp(floor, 100) as u8
    }
}

#[embassy_executor::task]
pub async fn cooling_task(bus: &'static BusMutex, mut led: Gpio<'static>) {
    let mut board_sensor = Tmp1075::with_address(TMP1075_BOARD, bus::device(bus));
    let mut vrm_sensor = Tmp1075::with_address(TMP1075_VRM, bus::device(bus));
    let mut fan = Regulator {
        duty: 100,
        integral: 0,
    };
    let mut ticker = Ticker::every(COOLING_PERIOD);
    let mut tick = 0u32;
    loop {
        ticker.next().await;
        tick = tick.wrapping_add(1);
        led.toggle();
        if CONTROLLER.lock().await.is_none() && tick.is_multiple_of(10) {
            find_controller(bus).await;
        }

        let board = temperature(&mut board_sensor).await;
        let by_vrm = temperature(&mut vrm_sensor).await;
        let dies = status::dies();
        let hottest_die = dies.iter().flatten().copied().max();
        // the regulator: its own reading or its neighbour's, the hotter
        let vrm = by_vrm.max(status::vrm());
        status::update(|s| {
            s.temp_left = board;
            s.temp_right = by_vrm;
            s.temp_asic = hottest_die;
        });

        let hot = hottest_die.is_some_and(|t| t >= MAX_DIE_TEMP)
            || board.is_some_and(|t| t >= MAX_BOARD_TEMP)
            || vrm.is_some_and(|t| t >= MAX_VRM_TEMP);
        if hot && !status::overheat() {
            defmt::error!(
                "overheat: board {=?} c°C, dies {=?} c°C, VRM {=?} c°C",
                board,
                dies,
                vrm
            );
        }
        let cool = hottest_die.is_none_or(|t| t < MAX_DIE_TEMP - COOL_MARGIN)
            && board.is_none_or(|t| t < MAX_BOARD_TEMP - COOL_MARGIN)
            && vrm.is_none_or(|t| t < MAX_VRM_TEMP - COOL_MARGIN);
        if hot {
            status::set_overheat(true);
        } else if cool && status::overheat() {
            defmt::info!("cooled down");
            status::set_overheat(false);
        }

        if let Some(dev) = CONTROLLER.lock().await.as_mut() {
            let full = status::overheat()
                || hottest_die.is_some_and(|t| t >= FAN_FULL_DIE)
                || board.is_some_and(|t| t >= FAN_FULL_BOARD)
                || vrm.is_some_and(|t| t >= FAN_FULL_VRM);
            let err = [
                hottest_die.map(|t| i32::from(t) - i32::from(FAN_TARGET_DIE)),
                board.map(|t| i32::from(t) - i32::from(FAN_TARGET_BOARD)),
            ]
            .into_iter()
            .flatten()
            .max();
            fan.duty = match err {
                _ if full => 100,
                Some(err) => fan.regulate(err, COOLING_PERIOD.as_secs() as i32),
                // no reading: keep the duty
                None => fan.duty,
            };
            for f in FANS {
                let _ = dev.set_duty_cycle(f, fan.duty).await;
            }
            if tick.is_multiple_of(10) {
                let rpm = [dev.rpm(FANS[0]).await.ok(), dev.rpm(FANS[1]).await.ok()];
                defmt::info!(
                    "board {=?} c°C, dies {=?} c°C, VRM {=?} c°C; fans {=u8} %, {=?} RPM",
                    board,
                    dies,
                    vrm,
                    fan.duty,
                    rpm
                );
            }
        }
    }
}
