//! The cooling task: every second, while the board is connected, it reads
//! the board's sensor (a TMP1075, `tmp1075`) and the dies' diodes into the
//! status, sets the fan (an EMC2301, `emc230x`) from the hottest die, or
//! from the board while no die is read, flags what must stop the chain (an
//! overheat, a fan that does not turn, a die it cannot read), and shows the
//! board's state on its LEDs. The module's own LED, if any, blinks while the
//! task runs. It feeds the watchdog as long as the chain task runs too. It
//! turns the fan up, and takes the diodes' references, when the chain asks.

use embassy_futures::select::{Either, select};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};
use embassy_time::{Duration, Instant, Ticker, Timer, with_timeout};
use emc230x::{Emc230x, FanSelect};
use tmp1075::Tmp1075;

use crate::{
    Module,
    board::{
        COOLING_PERIOD, EMC2301, FAN_FULL_BOARD, FAN_FULL_DIE, FAN_FULL_VRM, FAN_MIN_PCT,
        FAN_SPIN_UP, FAN_STOPPED_READS, FAN_STOPPED_RPM, FAN_TARGET_BOARD, FAN_TARGET_DIE,
        MAX_BOARD_TEMP, MAX_DIE_TEMP, TMP1075, WATCHDOG,
    },
    bus::{self, BoardI2c, BusMutex},
    diodes::{Calibration, Diodes},
    expander::{self, Input, Output},
    module::{Watchdog as _, drive},
    status,
};

/// The board's only fan.
const FAN: FanSelect = FanSelect(1);
/// Gains in percent of duty per °C and per °C·s, temperatures being in
/// hundredths of °C.
const KP: i32 = 5;
const KI_PER_100: i32 = 15;
/// The integral alone spans the slowest duty to full speed.
const INTEGRAL_MAX: i32 = (100 - FAN_MIN_PCT as i32) * 100;
/// Hundredths of °C below the limits at which an overheat is over.
const COOL_MARGIN: i16 = 5_00;
/// How long the chain waits for an answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(6);

/// What the chain asks for.
enum Ask {
    SpinUp,
    Calibrate,
}

static ASKS: Channel<CriticalSectionRawMutex, Ask, 1> = Channel::new();
static TURNS: Signal<CriticalSectionRawMutex, bool> = Signal::new();
static CALIBRATED: Signal<CriticalSectionRawMutex, Calibration> = Signal::new();

async fn ask<T: Send>(what: Ask, answer: &'static Signal<CriticalSectionRawMutex, T>) -> Option<T> {
    answer.reset();
    let answered = async {
        ASKS.send(what).await;
        answer.wait().await
    };
    with_timeout(ANSWER_TIMEOUT, answered).await.ok()
}

/// The fan at full speed; whether it turns.
pub async fn spin_up() -> bool {
    ask(Ask::SpinUp, &TURNS).await.unwrap_or(false)
}

/// Takes the dies' diodes against the board's sensor, the chips set up and
/// idle: asked again until they are settled.
pub async fn calibrate() -> Calibration {
    ask(Ask::Calibrate, &CALIBRATED)
        .await
        .unwrap_or(Calibration::Unread)
}

/// The board's fan, its LEDs (lit low: alive, hashing, overheat, chips
/// powered), its alerts (active low) and its diodes.
pub struct Parts<M: Module> {
    /// The module's own LED, lit high.
    pub led: Option<M::Output>,
    pub leds: [Output<M>; 4],
    pub fan_alert: Input<M>,
    pub temp_alert: Input<M>,
    pub diodes: Diodes<M>,
    pub watchdog: M::Watchdog,
}

/// The TMP1075's temperature, in hundredths of °C.
async fn board_temp<M: Module>(sensor: &mut Tmp1075<BoardI2c<M>>) -> Option<i16> {
    let t = sensor.get_temperature_float().await.ok()?;
    Some((t * 100.0) as i16)
}

struct Fan<M: Module> {
    dev: Option<Emc230x<BoardI2c<M>>>,
    duty: u8,
    integral: i32,
    /// Readings in a row with the fan still, the chips powered.
    still: u8,
}

impl<M: Module> Fan<M> {
    /// Finds the fan controller of a newly connected board: the fan at full
    /// speed, and there again when nobody writes to the controller for 4 s.
    async fn find(&mut self, bus: &'static BusMutex<M>) {
        self.dev = None;
        let mut dev = match Emc230x::new(bus::device::<M>(bus), EMC2301).await {
            Ok(dev) => dev,
            Err(e) => {
                defmt::warn!("no EMC2301: {}", defmt::Debug2Format(&e));
                return;
            }
        };
        let watched = match dev.config().await {
            Ok(mut config) => {
                config.set_wd_en(true);
                dev.set_config(config).await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = watched {
            defmt::warn!("EMC2301 not set up: {}", defmt::Debug2Format(&e));
            return;
        }
        self.dev = Some(dev);
        self.set(100).await;
    }

    async fn set(&mut self, pct: u8) -> bool {
        self.duty = pct;
        match self.dev.as_mut() {
            Some(dev) => dev.set_duty_cycle(FAN, pct).await.is_ok(),
            None => false,
        }
    }

    async fn rpm(&mut self) -> Option<u16> {
        self.dev.as_mut()?.rpm(FAN).await.ok()
    }

    /// Full speed; whether the fan turns within [`FAN_SPIN_UP`].
    async fn spin_up(&mut self) -> bool {
        self.integral = INTEGRAL_MAX;
        if !self.set(100).await {
            defmt::error!("the fan controller does not answer");
            return false;
        }
        let end = Instant::now() + FAN_SPIN_UP;
        loop {
            Timer::after_millis(200).await;
            let rpm = self.rpm().await;
            if rpm.is_some_and(|rpm| rpm >= FAN_STOPPED_RPM) {
                defmt::info!("the fan turns: {=?} RPM", rpm);
                return true;
            }
            if Instant::now() >= end {
                defmt::error!("the fan does not turn: {=?} RPM at full speed", rpm);
                return false;
            }
        }
    }

    /// The duty for `err` hundredths of °C over the target.
    fn regulate(&mut self, err: i32, dt_s: i32) -> u8 {
        let floor = i32::from(FAN_MIN_PCT);
        self.integral = (self.integral + err * KI_PER_100 * dt_s / 100).clamp(0, INTEGRAL_MAX);
        let pct = floor + (err * KP + self.integral) / 100;
        pct.clamp(floor, 100) as u8
    }
}

/// Runs for ever.
pub async fn run<M: Module>(bus: &'static BusMutex<M>, parts: Parts<M>) -> ! {
    let Parts {
        mut led,
        mut leds,
        mut fan_alert,
        mut temp_alert,
        mut diodes,
        mut watchdog,
    } = parts;
    let mut tmp1075 = Tmp1075::with_address(TMP1075, bus::device::<M>(bus));
    let mut fan = Fan::<M> {
        dev: None,
        duty: 100,
        integral: 0,
        still: 0,
    };
    let mut seen = None;
    let mut ticker = Ticker::every(COOLING_PERIOD);
    let mut tick = 0u32;
    let mut alive = false;
    let mut last_alerts = (false, false);
    status::chain_seen();
    watchdog.start(WATCHDOG);
    loop {
        let asked = select(ticker.next(), ASKS.receive()).await;
        if status::chain_alive() {
            watchdog.feed();
        }
        if let Either::Second(what) = asked {
            match what {
                Ask::SpinUp => {
                    if fan.dev.is_none() {
                        fan.find(bus).await;
                    }
                    TURNS.signal(fan.spin_up().await);
                }
                Ask::Calibrate => CALIBRATED.signal(match board_temp::<M>(&mut tmp1075).await {
                    Some(t) => diodes.calibrate(f32::from(t) / 100.0).await,
                    None => {
                        defmt::warn!("no board temperature to take the diodes against");
                        Calibration::Unread
                    }
                }),
            }
            continue;
        }
        tick = tick.wrapping_add(1);
        alive = !alive;
        if let Some(led) = led.as_mut() {
            drive(led, alive);
        }

        let Some(link) = status::link() else {
            seen = None;
            fan.dev = None;
            status::update(|s| {
                s.temp_left = None;
                s.temp_asic = None;
            });
            continue;
        };
        if seen != Some(link) {
            seen = Some(link);
            fan.find(bus).await;
            for led in &mut leds {
                if let Err(e) = led.configure().await {
                    expander::restart::<M>(e);
                }
            }
            if let Err(e) = diodes.connect().await {
                expander::restart::<M>(e);
            }
        }

        let board = board_temp::<M>(&mut tmp1075).await;
        let dies = if status::powered() {
            diodes.read().await
        } else {
            Default::default()
        };
        if dies.iter().all(Option::is_some) {
            status::dies_seen();
        }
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
        if let (Ok(fan), Ok(temp)) = (fan_alert.is_low().await, temp_alert.is_low().await)
            && (fan, temp) != last_alerts
        {
            if fan {
                defmt::warn!("fan controller alert");
            }
            if temp {
                defmt::warn!("TMP1075 alert");
            }
            last_alerts = (fan, temp);
        }
        if hot {
            status::set_overheat(true);
        } else if cool && status::overheat() {
            defmt::info!("cooled down");
            status::set_overheat(false);
        }

        if fan.dev.is_none() {
            fan.find(bus).await;
        }
        // no controller or no reading counts as no fan
        let rpm = fan.rpm().await;
        fan.still = match rpm {
            _ if !status::powered() => 0,
            Some(rpm) if rpm >= FAN_STOPPED_RPM => 0,
            _ => fan.still.saturating_add(1),
        };
        if fan.still >= FAN_STOPPED_READS && !status::fan_stopped() {
            defmt::error!("the fan is stopped: {=?} RPM", rpm);
            status::set_fan_stopped();
        }

        let full = status::overheat()
            || hottest_die.is_some_and(|t| t >= FAN_FULL_DIE)
            || board.is_some_and(|t| t >= FAN_FULL_BOARD)
            || vrm.is_some_and(|t| t >= FAN_FULL_VRM)
            // the chips powered and their dies not read yet
            || (status::powered() && hottest_die.is_none());
        let err = [
            hottest_die.map(|t| i32::from(t) - i32::from(FAN_TARGET_DIE)),
            board.map(|t| i32::from(t) - i32::from(FAN_TARGET_BOARD)),
        ]
        .into_iter()
        .flatten()
        .max();
        let duty = match err {
            _ if full => 100,
            Some(err) => fan.regulate(err, COOLING_PERIOD.as_secs() as i32),
            // no reading: keep the duty
            None => fan.duty,
        };
        if !fan.set(duty).await {
            // looked for again at the next reading
            fan.dev = None;
        }
        if tick.is_multiple_of(10) {
            defmt::info!(
                "board {=?} c°C, dies {=?} c°C, VRM {=?} c°C; fan {=u8} %, {=?} RPM",
                board,
                dies,
                vrm,
                duty,
                rpm
            );
        }

        let lit = [
            alive,
            status::get().hashing,
            status::overheat(),
            status::powered(),
        ];
        for (led, on) in leds.iter_mut().zip(lit) {
            let _ = led.set(!on).await;
        }
    }
}
