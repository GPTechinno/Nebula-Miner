//! The cooling task: every second, while the board is connected, it reads
//! the board's sensor and the dies' diodes into the status, sets the fan
//! (an EMC2301 in direct setting mode) from the hottest die, or from the
//! board while no die is read, flags an overheat that stops the chain, and
//! shows the board's state on its LEDs. The RP2040's own LED blinks while
//! the task runs. It takes the diodes' references when the chain asks.

use embassy_futures::select::{Either, select};
use embassy_rp::gpio::Output;
use embassy_time::Ticker;
use embedded_hal_async::i2c::I2c;

use crate::{
    board::{
        COOLING_PERIOD, EMC2301, FAN_FULL_BOARD, FAN_FULL_DIE, FAN_FULL_VRM, FAN_MIN_PCT,
        FAN_TARGET_BOARD, FAN_TARGET_DIE, MAX_BOARD_TEMP, MAX_DIE_TEMP, TMP1075,
        expander::{FAN_ALERT, LED1, LED2, LED3, LED4, LEDS, TEMP_ALERT},
    },
    bus::BoardI2c,
    diodes, expander, status,
};

/// EMC2301 registers.
const FAN1_SETTING: u8 = 0x30;
const FAN1_CONFIG1: u8 = 0x32;
const FAN1_TACH: u8 = 0x3E;
const PRODUCT_ID: u8 = 0xFD;
const MANUFACTURER_ID: u8 = 0xFE;
const SMSC: u8 = 0x5D;
/// Direct setting, a 500 RPM minimum (tach count multiplier 1), five edges
/// a turn (two poles), the default update time.
const CONFIG1: u8 = 0x0B;
/// RPM = TACH_FACTOR × multiplier / count.
const TACH_FACTOR: u32 = 3_932_160;

/// Gains in percent of duty per °C and per °C·s, temperatures being in
/// hundredths of °C.
const KP: i32 = 5;
const KI_PER_100: i32 = 15;
/// Hundredths of °C below the limits at which an overheat is over.
const COOL_MARGIN: i16 = 5_00;

/// The TMP1075's temperature, in hundredths of °C: 12 bits left aligned,
/// 1/16 °C.
async fn tmp1075(i2c: &mut BoardI2c) -> Option<i16> {
    let mut t = [0u8; 2];
    i2c.write_read(TMP1075, &[0x00], &mut t).await.ok()?;
    // an all-ones word is an undriven bus
    if t == [0xFF, 0xFF] {
        return None;
    }
    Some(((i32::from(i16::from_be_bytes(t) >> 4) * 100) / 16) as i16)
}

struct Fan {
    found: bool,
    duty: u8,
    integral: i32,
}

impl Fan {
    async fn probe(i2c: &mut BoardI2c) -> Self {
        let mut id = [0u8; 2];
        let found = i2c
            .write_read(EMC2301, &[PRODUCT_ID], &mut id[..1])
            .await
            .is_ok()
            && i2c
                .write_read(EMC2301, &[MANUFACTURER_ID], &mut id[1..])
                .await
                .is_ok()
            && id[1] == SMSC;
        if found {
            defmt::info!("EMC2301: product {=u8:#04x}", id[0]);
            let _ = i2c.write(EMC2301, &[FAN1_CONFIG1, CONFIG1]).await;
        } else {
            defmt::warn!("no EMC2301");
        }
        Self {
            found,
            duty: 100,
            integral: 0,
        }
    }

    async fn set(&mut self, i2c: &mut BoardI2c, pct: u8) {
        self.duty = pct.min(100);
        let raw = (u16::from(self.duty) * 255 / 100) as u8;
        let _ = i2c.write(EMC2301, &[FAN1_SETTING, raw]).await;
    }

    async fn rpm(i2c: &mut BoardI2c) -> Option<u32> {
        let mut t = [0u8; 2];
        i2c.write_read(EMC2301, &[FAN1_TACH], &mut t[..1])
            .await
            .ok()?;
        i2c.write_read(EMC2301, &[FAN1_TACH + 1], &mut t[1..])
            .await
            .ok()?;
        let count = (u32::from(t[0]) << 5) | u32::from(t[1] >> 3);
        // the counter saturates on a stopped fan
        Some(if count == 0 || count >= 0x1FFF {
            0
        } else {
            TACH_FACTOR / count
        })
    }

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
pub async fn cooling_task(mut i2c: BoardI2c, mut led: Output<'static>) {
    let mut fan = None::<Fan>;
    let mut seen = None;
    let mut ticker = Ticker::every(COOLING_PERIOD);
    let mut tick = 0u32;
    let mut alive = false;
    let mut last_alerts = 0;
    loop {
        if let Either::Second(()) = select(ticker.next(), diodes::CALIBRATE.wait()).await {
            let ok = match tmp1075(&mut i2c).await {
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
            status::update(|s| {
                s.temp_left = None;
                s.temp_asic = None;
            });
            continue;
        };
        if seen != Some(link) {
            seen = Some(link);
            fan = Some(Fan::probe(&mut i2c).await);
        }

        let board = tmp1075(&mut i2c).await;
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

        if let Some(fan) = fan.as_mut().filter(|f| f.found) {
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
            let pct = match err {
                _ if full => 100,
                Some(err) => fan.regulate(err, COOLING_PERIOD.as_secs() as i32),
                // no reading: keep the duty
                None => fan.duty,
            };
            fan.set(&mut i2c, pct).await;
            if tick.is_multiple_of(10) {
                let rpm = Fan::rpm(&mut i2c).await;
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
