//! The cooling task: every second, while the board is connected, it reads
//! the board's sensor (a TMP1075, `tmp1075`) and the dies' diodes into the
//! status, sets the fan (an EMC2301, `emc230x`) from the hottest die, or
//! from the board while no die is read, flags an overheat that stops the
//! chain, and shows the board's state on its LEDs. The RP2040's own LED
//! blinks while the task runs. It takes the diodes' references when the
//! chain asks.

use embassy_futures::select::{Either, select};
use embassy_rp::gpio::Output;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embassy_time::Ticker;
use emc230x::{Emc230x, FanSelect};
use tmp1075::Tmp1075;

use crate::{
    board::{
        COOLING_PERIOD, EMC2301, FAN_FULL_BOARD, FAN_FULL_DIE, FAN_FULL_VRM, FAN_MIN_PCT,
        FAN_TARGET_BOARD, FAN_TARGET_DIE, MAX_BOARD_TEMP, MAX_DIE_TEMP, TMP1075,
        expander::{FAN_ALERT, LED1, LED2, LED3, LED4, LEDS, TEMP_ALERT},
    },
    bus::{self, BoardI2c, BusMutex},
    diodes, expander, status,
};

/// The board's only fan.
const FAN: FanSelect = FanSelect(1);
/// Gains in percent of duty per °C and per °C·s, temperatures being in
/// hundredths of °C.
const KP: i32 = 5;
const KI_PER_100: i32 = 15;
/// Hundredths of °C below the limits at which an overheat is over.
const COOL_MARGIN: i16 = 5_00;

/// The fan controller, once found on the board; the chain task sets it to
/// full speed before the supplies come up.
static CONTROLLER: Mutex<CriticalSectionRawMutex, Option<Emc230x<BoardI2c>>> = Mutex::new(None);

/// Finds the fan controller of a newly connected board.
async fn find_controller(bus: &'static BusMutex) {
    let found = match Emc230x::new(bus::device(bus), EMC2301).await {
        Ok(dev) => Some(dev),
        Err(e) => {
            defmt::warn!("no EMC2301: {}", defmt::Debug2Format(&e));
            None
        }
    };
    *CONTROLLER.lock().await = found;
}

/// The fan at full speed; whether it was set.
pub async fn full_speed(bus: &'static BusMutex) -> bool {
    if CONTROLLER.lock().await.is_none() {
        find_controller(bus).await;
    }
    match CONTROLLER.lock().await.as_mut() {
        Some(dev) => dev.set_duty_cycle(FAN, 100).await.is_ok(),
        None => false,
    }
}

/// The TMP1075's temperature, in hundredths of °C.
async fn board_temp(sensor: &mut Tmp1075<BoardI2c>) -> Option<i16> {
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
pub async fn cooling_task(bus: &'static BusMutex, mut led: Output<'static>) {
    let mut i2c = bus::device(bus);
    let mut tmp1075 = Tmp1075::with_address(TMP1075, bus::device(bus));
    let mut fan = Regulator {
        duty: 100,
        integral: 0,
    };
    let mut seen = None;
    let mut ticker = Ticker::every(COOLING_PERIOD);
    let mut tick = 0u32;
    let mut alive = false;
    let mut last_alerts = 0;
    loop {
        if let Either::Second(()) = select(ticker.next(), diodes::CALIBRATE.wait()).await {
            let ok = match board_temp(&mut tmp1075).await {
                Some(t) => diodes::calibrate(&mut i2c, f32::from(t) / 100.0).await,
                None => {
                    defmt::warn!("no board temperature to take the diodes against");
                    false
                }
            };
            diodes::CALIBRATED.signal(ok);
            continue;
        }
        tick = tick.wrapping_add(1);
        led.toggle();

        let Some(link) = status::link() else {
            seen = None;
            *CONTROLLER.lock().await = None;
            status::update(|s| {
                s.temp_left = None;
                s.temp_asic = None;
            });
            continue;
        };
        if seen != Some(link) {
            seen = Some(link);
            find_controller(bus).await;
        }

        let board = board_temp(&mut tmp1075).await;
        let dies = if status::powered() {
            diodes::read(&mut i2c).await
        } else {
            Default::default()
        };
        let hottest_die = dies.iter().flatten().copied().max();
        let vrm = status::get().temp_right;
        status::update(|s| {
            s.temp_left = board;
            s.temp_asic = hottest_die;
        });

        let hot = hottest_die.is_some_and(|t| t >= MAX_DIE_TEMP)
            || board.is_some_and(|t| t >= MAX_BOARD_TEMP);
        if hot && !status::overheat() {
            defmt::error!("overheat: board {=?} c°C, dies {=?} c°C", board, dies);
        }
        let cool = hottest_die.is_none_or(|t| t < MAX_DIE_TEMP - COOL_MARGIN)
            && board.is_none_or(|t| t < MAX_BOARD_TEMP - COOL_MARGIN);
        if let Ok(levels) = expander::inputs(&mut i2c).await {
            let alerts = !levels & (FAN_ALERT | TEMP_ALERT);
            if alerts != last_alerts {
                if alerts & FAN_ALERT != 0 {
                    defmt::warn!("fan controller alert");
                }
                if alerts & TEMP_ALERT != 0 {
                    defmt::warn!("TMP1075 alert");
                }
                last_alerts = alerts;
            }
        }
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
            let _ = dev.set_duty_cycle(FAN, fan.duty).await;
            if tick.is_multiple_of(10) {
                let rpm = dev.rpm(FAN).await.ok();
                defmt::info!(
                    "board {=?} c°C, dies {=?} c°C, VRM {=?} c°C; fan {=u8} %, {=?} RPM",
                    board,
                    dies,
                    vrm,
                    fan.duty,
                    rpm
                );
            }
        }

        // LEDs lit low: 1 alive, 2 hashing, 3 overheat, 4 chips powered
        alive = !alive;
        let s = status::get();
        let lit = [
            (LED1, alive),
            (LED2, s.hashing),
            (LED3, status::overheat()),
            (LED4, status::powered()),
        ]
        .into_iter()
        .filter(|(_, on)| *on)
        .fold(0, |acc, (led, _)| acc | led);
        let _ = expander::set(&mut i2c, LEDS, LEDS & !lit).await;
    }
}
