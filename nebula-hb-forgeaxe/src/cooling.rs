//! The cooling task: every second it reads the board's temperatures into
//! the status, sets the fan (an EMC2302, `emc230x`) from the hottest board
//! reading and the hottest die, and flags an overheat that stops the chain.

use embassy_rp::{gpio::Output, watchdog::Watchdog};
use embassy_time::Ticker;
use emc230x::{Emc230x, FanSelect};
use tmp1x2::{SlaveAddr, Tmp1x2, marker::mode::Continuous};
use tmp464::{AsyncTMP464, Channel, Temperature};

use crate::{
    board::{
        ASIC_CNT, COOLING_PERIOD, EMC2302, FAN, FAN_FULL_BOARD, FAN_FULL_DIE, FAN_MIN_PCT,
        FAN_STOPPED_READS, FAN_STOPPED_RPM, FAN_TARGET_BOARD, MAX_BOARD_TEMP, MAX_DIE_TEMP,
        NEAR_BOARD_TEMP, NEAR_DIE_TEMP, TMP464, WATCHDOG,
    },
    bus::{self, BoardI2c, BusMutex},
    status,
};

/// Gains in percent of duty per °C and per °C·s, temperatures being in
/// hundredths of °C.
const KP: i32 = 5;
const KI_PER_100: i32 = 15;

type Tmp102 = Tmp1x2<BoardI2c, Continuous>;

/// A TMP102's temperature, in hundredths of °C.
async fn tmp102(sensor: &mut Tmp102) -> Option<i16> {
    let t = sensor.read_temperature().await.ok()?;
    Some((t * 100.0) as i16)
}

fn centi(t: Temperature) -> Option<i16> {
    (!t.is_short_circuit()).then(|| (t.millicelsius() / 10) as i16)
}

struct Fans {
    dev: Option<Emc230x<BoardI2c>>,
    duty: u8,
    integral: i32,
}

impl Fans {
    async fn probe(bus: &'static BusMutex) -> Self {
        let dev = match Emc230x::new(bus::device(bus), EMC2302).await {
            Ok(dev) => {
                defmt::info!("EMC230x: {=u16} fans", dev.count());
                Some(dev)
            }
            Err(e) => {
                defmt::warn!("no EMC2302: {}", defmt::Debug2Format(&e));
                None
            }
        };
        Self {
            dev,
            duty: 100,
            integral: 0,
        }
    }

    async fn set(&mut self, pct: u8) {
        self.duty = pct.min(100);
        if let Some(dev) = self.dev.as_mut() {
            for fan in 1..=dev.count() {
                let _ = dev.set_duty_cycle(FanSelect(fan), self.duty).await;
            }
        }
    }

    async fn rpm(&mut self, fan: u16) -> Option<u16> {
        self.dev.as_mut()?.rpm(FanSelect(fan)).await.ok()
    }

    /// The duty for how far the furthest reading is over its target, °C/100.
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
pub async fn cooling_task(
    bus: &'static BusMutex,
    mut led_alive: Output<'static>,
    mut watchdog: Watchdog,
) {
    crate::eeprom::log_all(bus).await;
    let mut fans = Fans::probe(bus).await;
    let mut tmp_hb = Tmp1x2::new(bus::device(bus), SlaveAddr::Default);
    let mut tmp_psu = Tmp1x2::new(bus::device(bus), SlaveAddr::Alternative(false, true));
    let mut tmp464 = match AsyncTMP464::with_address(bus::device(bus), TMP464).await {
        Ok(t) => Some(t),
        Err(e) => {
            defmt::warn!("no TMP464: {}", defmt::Debug2Format(&e));
            None
        }
    };
    let mut ticker = Ticker::every(COOLING_PERIOD);
    let mut tick = 0u32;
    let mut still = 0u8;
    status::chain_seen();
    watchdog.start(WATCHDOG);
    loop {
        ticker.next().await;
        if status::chain_alive() {
            watchdog.feed(WATCHDOG);
        }
        tick = tick.wrapping_add(1);
        led_alive.toggle();

        let board = tmp102(&mut tmp_hb).await;
        let psu = tmp102(&mut tmp_psu).await;
        let mut local = None;
        let mut dies = [None::<i16>; ASIC_CNT];
        if tmp464.is_none()
            && let Ok(t) = AsyncTMP464::with_address(bus::device(bus), TMP464).await
        {
            defmt::info!("TMP464 found");
            tmp464 = Some(t);
        }
        let temps = match tmp464.as_mut() {
            Some(t) => t.temperatures().await.ok(),
            None => None,
        };
        status::set_die_sensor(temps.is_some());
        if let Some(t) = tmp464.as_mut()
            && let Some(temps) = temps
        {
            local = centi(temps.local());
            let open = t.open_status().await.unwrap_or_default();
            if status::powered() {
                for (i, die) in dies.iter_mut().enumerate() {
                    let ch = Channel::remote(i as u8 + 1).unwrap();
                    if !open.contains(ch) {
                        *die = temps.get(ch).and_then(centi);
                    }
                }
            }
        }
        let hottest_die = dies.iter().flatten().copied().max();
        if hottest_die.is_some() {
            status::die_seen();
        }
        let hashboard = [board, local].into_iter().flatten().max();
        // the limits hold for the supply's board too
        let hottest_board = hashboard.max(psu);
        status::update(|s| {
            s.temp_left = board;
            s.temp_right = local;
            s.temp_asic = hottest_die;
        });

        let hot = hottest_die.is_some_and(|t| t >= MAX_DIE_TEMP)
            || hottest_board.is_some_and(|t| t >= MAX_BOARD_TEMP);
        if hot && !status::overheat() {
            defmt::error!(
                "overheat: board {=?} c°C, die {=?} c°C",
                hottest_board,
                hottest_die
            );
        }
        status::set_near_limit(
            hottest_die.is_some_and(|t| t >= NEAR_DIE_TEMP)
                || hottest_board.is_some_and(|t| t >= NEAR_BOARD_TEMP),
        );
        // cooled down: 5 °C below the limits
        let cool = hottest_die.is_none_or(|t| t < MAX_DIE_TEMP - 5_00)
            && hottest_board.is_none_or(|t| t < MAX_BOARD_TEMP - 5_00);
        if hot {
            status::set_overheat(true);
        } else if cool && status::overheat() {
            defmt::info!("cooled down");
            status::set_overheat(false);
        }

        // no controller or no reading counts as no fan
        let rpm = fans.rpm(FAN).await;
        still = match rpm {
            Some(rpm) if rpm >= FAN_STOPPED_RPM => 0,
            _ => still.saturating_add(1),
        };
        let stopped = still >= FAN_STOPPED_READS;
        if stopped != status::fan_stopped() {
            if stopped {
                defmt::error!("the fan is stopped: {=?} RPM", rpm);
            } else {
                defmt::info!("the fan turns: {=?} RPM", rpm);
            }
            status::set_fan_stopped(stopped);
        }

        if fans.dev.is_some() {
            let full = status::overheat()
                || hottest_die.is_some_and(|t| t >= FAN_FULL_DIE)
                || hottest_board.is_some_and(|t| t >= FAN_FULL_BOARD);
            let over = |t: Option<i16>, target| t.map(|t| i32::from(t) - i32::from(target));
            let err =
                over(hashboard, FAN_TARGET_BOARD).max(over(hottest_die, status::die_target()));
            let pct = match err {
                _ if full => 100,
                Some(err) => fans.regulate(err, COOLING_PERIOD.as_secs() as i32),
                // no reading: keep the duty
                None => fans.duty,
            };
            fans.set(pct).await;
            status::set_fan_pct(fans.duty);
            if tick.is_multiple_of(10) {
                defmt::info!(
                    "board {=?} c°C, TMP464 {=?}, dies {=?}, PSU {=?}; fan {=u8} %, {=?} RPM",
                    board,
                    local,
                    dies,
                    psu,
                    fans.duty,
                    rpm
                );
            }
        }
    }
}
