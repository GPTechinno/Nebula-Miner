//! The cooling task: every second it reads the board's temperatures into
//! the status, sets the two fans (an EMC2302 in direct setting mode) from
//! the hottest board reading, and flags an overheat that stops the chain.

use embassy_rp::gpio::Output;
use embassy_time::Ticker;
use embedded_hal_async::i2c::I2c;
use tmp464::{AsyncTMP464, Channel, Temperature};

use crate::{
    board::{
        ASIC_CNT, COOLING_PERIOD, EMC2302, FAN_FULL_BOARD, FAN_FULL_DIE, FAN_MIN_PCT, FAN_TARGET,
        MAX_BOARD_TEMP, MAX_DIE_TEMP, TMP102_HB, TMP102_PSU, TMP464,
    },
    bus::BoardI2c,
    status,
};

/// EMC2302 registers.
const FAN1_SETTING: u8 = 0x30;
const FAN1_CONFIG1: u8 = 0x32;
const FAN1_TACH: u8 = 0x3E;
/// Fan 2's registers are fan 1's plus this.
const FAN2_OFFSET: u8 = 0x10;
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

/// A TMP102's temperature, in hundredths of °C: 12 bits left aligned,
/// 1/16 °C.
async fn tmp102(i2c: &mut BoardI2c, addr: u8) -> Option<i16> {
    let mut t = [0u8; 2];
    i2c.write_read(addr, &[0x00], &mut t).await.ok()?;
    // an all-ones word is an undriven bus
    if t == [0xFF, 0xFF] {
        return None;
    }
    Some(((i32::from(i16::from_be_bytes(t) >> 4) * 100) / 16) as i16)
}

fn centi(t: Temperature) -> Option<i16> {
    (!t.is_short_circuit()).then(|| (t.millicelsius() / 10) as i16)
}

struct Fans {
    found: bool,
    duty: u8,
    integral: i32,
}

impl Fans {
    async fn probe(i2c: &mut BoardI2c) -> Self {
        let mut id = [0u8; 2];
        let found = i2c
            .write_read(EMC2302, &[PRODUCT_ID], &mut id[..1])
            .await
            .is_ok()
            && i2c
                .write_read(EMC2302, &[MANUFACTURER_ID], &mut id[1..])
                .await
                .is_ok()
            && id[1] == SMSC;
        if found {
            defmt::info!("EMC2302: product {=u8:#04x}", id[0]);
            for offset in [0, FAN2_OFFSET] {
                let _ = i2c.write(EMC2302, &[FAN1_CONFIG1 + offset, CONFIG1]).await;
            }
        } else {
            defmt::warn!("no EMC2302");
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
        for offset in [0, FAN2_OFFSET] {
            let _ = i2c.write(EMC2302, &[FAN1_SETTING + offset, raw]).await;
        }
    }

    async fn rpm(i2c: &mut BoardI2c, offset: u8) -> Option<u32> {
        let mut t = [0u8; 2];
        i2c.write_read(EMC2302, &[FAN1_TACH + offset], &mut t[..1])
            .await
            .ok()?;
        i2c.write_read(EMC2302, &[FAN1_TACH + 1 + offset], &mut t[1..])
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

    /// The duty for the hottest board reading, °C/100.
    fn regulate(&mut self, hottest: i16, dt_s: i32) -> u8 {
        let err = i32::from(hottest) - i32::from(FAN_TARGET);
        let floor = i32::from(FAN_MIN_PCT);
        // the integral alone spans the floor to full speed
        self.integral =
            (self.integral + err * KI_PER_100 * dt_s / 100).clamp(0, (100 - floor) * 100);
        let pct = floor + (err * KP + self.integral) / 100;
        pct.clamp(floor, 100) as u8
    }
}

#[embassy_executor::task]
pub async fn cooling_task(mut i2c: BoardI2c, tmp464: BoardI2c, mut led_alive: Output<'static>) {
    crate::eeprom::log_all(&mut i2c).await;
    let mut fans = Fans::probe(&mut i2c).await;
    let mut tmp464 = match AsyncTMP464::with_address(tmp464, TMP464).await {
        Ok(t) => Some(t),
        Err(e) => {
            defmt::warn!("no TMP464: {}", defmt::Debug2Format(&e));
            None
        }
    };
    let mut ticker = Ticker::every(COOLING_PERIOD);
    let mut tick = 0u32;
    loop {
        ticker.next().await;
        tick = tick.wrapping_add(1);
        led_alive.toggle();

        let board = tmp102(&mut i2c, TMP102_HB).await;
        let psu = tmp102(&mut i2c, TMP102_PSU).await;
        let mut local = None;
        let mut dies = [None::<i16>; ASIC_CNT];
        if let Some(t) = tmp464.as_mut()
            && let Ok(temps) = t.temperatures().await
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
        let hottest_board = [board, local].into_iter().flatten().max();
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
        // cooled down: 5 °C below the limits
        let cool = hottest_die.is_none_or(|t| t < MAX_DIE_TEMP - 5_00)
            && hottest_board.is_none_or(|t| t < MAX_BOARD_TEMP - 5_00);
        if hot {
            status::set_overheat(true);
        } else if cool && status::overheat() {
            defmt::info!("cooled down");
            status::set_overheat(false);
        }

        if fans.found {
            let full = status::overheat()
                || hottest_die.is_some_and(|t| t >= FAN_FULL_DIE)
                || hottest_board.is_some_and(|t| t >= FAN_FULL_BOARD);
            let pct = match hottest_board {
                _ if full => 100,
                Some(t) => fans.regulate(t, COOLING_PERIOD.as_secs() as i32),
                // no reading: keep the duty
                None => fans.duty,
            };
            fans.set(&mut i2c, pct).await;
            if tick.is_multiple_of(10) {
                let rpm1 = Fans::rpm(&mut i2c, 0).await;
                let rpm2 = Fans::rpm(&mut i2c, FAN2_OFFSET).await;
                defmt::info!(
                    "board {=?} c°C, TMP464 {=?}, dies {=?}, PSU {=?}; fans {=u8} %, {=?} {=?} RPM",
                    board,
                    local,
                    dies,
                    psu,
                    fans.duty,
                    rpm1,
                    rpm2
                );
            }
        }
    }
}
