//! The board's diagnosis of itself, and what it keeps of it: the points
//! measured, and the setting they give for the power the control board allows.

use core::cell::{Cell, RefCell};

use embassy_futures::select::{Either, select};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Ticker};
use heapless::Vec;
use nebula_diag::{
    Curve, MAX_POINTS, Order, Plan, Search, Trial, Verdict,
    store::{self, Writer},
    trial::{JOB_PERIOD_MS, Next, Outcome, Sample, test_job},
};
use nebula_hicd::{
    ChainConfig, ChainError, DiagError, DiagState, DiagStatus, Point, PowerError, PowerResult,
    Setting,
};

use crate::{
    board::{CHIPS, DIAG_TICKET, IOUT_MAX_PCT, SETUP_RETRIES, VIN_MIN_MV, VOUT_MAX_MV},
    chain::{self, AsicChain, COMMANDS, Command, Drive, Hw},
    flash::Store,
    power::Reading,
    status,
};

type Shared<T> = Mutex<CriticalSectionRawMutex, T>;

static STATUS: Shared<Cell<DiagStatus>> = Mutex::new(Cell::new(DiagStatus {
    state: DiagState::None,
    run: 0,
    points: 0,
    elapsed_s: 0,
    trying: None,
    error: None,
}));
/// What the control board reads: the running diagnosis's points, else those
/// of the flash.
static POINTS: Shared<RefCell<Vec<Point, MAX_POINTS>>> = Mutex::new(RefCell::new(Vec::new()));
/// What the board goes by.
static CURVE: Shared<RefCell<Option<Curve>>> = Mutex::new(RefCell::new(None));
/// The power the control board allows, mW.
static TARGET: Shared<Cell<Option<u32>>> = Mutex::new(Cell::new(None));
/// [`TARGET`] changed.
pub static TARGET_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Added to the curve's supplies since the chips failed at one, mV.
static EXTRA_MV: Shared<Cell<u16>> = Mutex::new(Cell::new(0));
/// By how much, and at most: errors that this does not mend come from
/// something else.
const EXTRA_STEP_MV: u16 = 10;
const EXTRA_MOST_MV: u16 = 50;

pub fn status() -> DiagStatus {
    STATUS.lock(Cell::get)
}

fn update(f: impl FnOnce(&mut DiagStatus)) {
    STATUS.lock(|c| {
        let mut s = c.get();
        f(&mut s);
        c.set(s);
    });
}

pub fn point(n: u8) -> Option<Point> {
    POINTS.lock(|p| p.borrow().get(usize::from(n)).copied())
}

/// Takes what the flash keeps.
pub fn load(flash: &mut Store) {
    let kept = store::load(flash);
    let (state, run) = match &kept {
        Some(k) if k.whole => (DiagState::Done, k.run),
        Some(k) => (DiagState::Partial, k.run),
        None => (DiagState::None, 0),
    };
    let points = kept.map(|k| k.points).unwrap_or_default();
    let curve = Curve::new(points.iter().copied());
    match curve.range_mw() {
        Some((min, max)) => defmt::info!(
            "diagnosis {=u32}, {}: {=usize} points, {=u32} to {=u32} mW",
            run,
            state,
            points.len(),
            min,
            max
        ),
        None => defmt::info!("never diagnosed"),
    }
    CURVE.lock(|c| *c.borrow_mut() = Some(curve));
    update(|s| {
        s.state = state;
        s.run = run;
        s.points = points.len() as u8;
        s.trying = None;
    });
    POINTS.lock(|p| *p.borrow_mut() = points);
}

fn curve<T>(f: impl FnOnce(&Curve) -> Option<T>) -> Option<T> {
    CURVE.lock(|c| c.borrow().as_ref().and_then(f))
}

/// Takes the power the board may use, `None` for its own setting.
pub fn set_power(target: Option<u32>) -> PowerResult {
    let expected = match target {
        None => None,
        Some(mw) => {
            let (min_mw, _) = curve(Curve::range_mw).ok_or(PowerError::NoDiagnosis)?;
            let point = curve(|c| c.at_power(mw)).ok_or(PowerError::TooLow { min_mw })?;
            Some(point)
        }
    };
    TARGET.lock(|t| t.set(target));
    TARGET_CHANGED.signal(());
    Ok(expected)
}

/// `setting` with what the chips turned out to need over their diagnosis.
fn mended(mut setting: Setting) -> Setting {
    setting.vdd_mv = (setting.vdd_mv + EXTRA_MV.lock(Cell::get)).min(VOUT_MAX_MV);
    setting
}

/// The share of the chips' hashes that are wrong at `freq_mhz` whatever their
/// supply, ppm, as far as the board knows.
pub fn wrong_ppm(freq_mhz: u16) -> u32 {
    curve(|c| c.at_freq(freq_mhz)).map_or(0, |p| p.errors_ppm)
}

/// The setting for the power allowed; `None` when the control board allows no
/// power in particular.
pub fn setting() -> Option<Setting> {
    let target = TARGET.lock(Cell::get)?;
    Some(mended(curve(|c| c.at_power(target))?.setting))
}

/// The setting closer to the power allowed than `freq_mhz`, where the board
/// takes `power_mw`.
pub fn trim(freq_mhz: u16, power_mw: u32) -> Option<Setting> {
    let target = TARGET.lock(Cell::get)?;
    Some(mended(curve(|c| c.trim(freq_mhz, power_mw, target))?))
}

/// The chips no longer hold the curve's supplies: more, until the board
/// restarts. The setting to go to from `at`, `None` if it has the highest
/// supply already.
pub fn more_supply(mut at: Setting) -> Option<Setting> {
    if at.vdd_mv >= VOUT_MAX_MV || EXTRA_MV.lock(Cell::get) >= EXTRA_MOST_MV {
        return None;
    }
    EXTRA_MV.lock(|e| e.set(e.get() + EXTRA_STEP_MV));
    at.vdd_mv = (at.vdd_mv + EXTRA_STEP_MV).min(VOUT_MAX_MV);
    Some(at)
}

/// Starts a diagnosis's status, before the chain task takes it up.
pub fn asked() {
    POINTS.lock(|p| p.borrow_mut().clear());
    update(|s| {
        *s = DiagStatus {
            state: DiagState::Running,
            run: s.run,
            ..DiagStatus::default()
        }
    });
}

/// The chips' own work, when no pool gives them any.
struct Jobs {
    seed: u64,
    sent: u32,
    next: Instant,
}

impl Jobs {
    /// Sends the chips a job when they are due one, and drops the nonces they
    /// found.
    async fn keep(&mut self, chain: &mut AsicChain<'_>) -> Result<(), ChainError> {
        while chain
            .poll_response()
            .await
            .map_err(chain::serial)?
            .is_some()
        {}
        if Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_millis(JOB_PERIOD_MS);
        self.sent = self.sent.wrapping_add(1);
        chain::send(chain, &test_job(self.seed, self.sent))
            .await
            .map(|_| ())
            .map_err(chain::serial)
    }
}

/// Over what the supply bears, or near what the board stops at.
fn over(r: &Reading) -> bool {
    r.vin_mv < VIN_MIN_MV
        || r.imax_ma > 0 && r.iout_ma > r.imax_ma * IOUT_MAX_PCT / 100
        || status::near_limit()
}

/// Brings the chips to the order's setting and tries it.
async fn attempt(
    chain: &mut AsicChain<'_>,
    drive: &mut Drive,
    psu: &mut crate::power::Psu,
    order: Order,
    plan: &Plan,
    jobs: &mut Jobs,
) -> Result<Outcome, DiagError> {
    drive.go(order.setting);
    drive.used = true;
    let mut telemetry = Instant::now();
    while !drive.there() {
        jobs.keep(chain).await.map_err(DiagError::Chain)?;
        drive.step(chain, psu).await.map_err(DiagError::Chain)?;
        if telemetry.elapsed() >= Duration::from_secs(1) {
            telemetry = Instant::now();
            chain::telemetry(psu).await;
            if chain::unsafe_dies() {
                return Err(DiagError::Unsafe);
            }
        }
    }
    let now_ms = || Instant::now().as_millis();
    let mut trial = Trial::new(order, CHIPS, plan.power_max_mw, now_ms());
    let mut ticker = Ticker::every(Duration::from_secs(1));
    loop {
        ticker.next().await;
        jobs.keep(chain).await.map_err(DiagError::Chain)?;
        let Some(r) = chain::telemetry(psu).await else {
            return Err(DiagError::Chain(ChainError::Power));
        };
        if chain::unsafe_dies() {
            return Err(DiagError::Unsafe);
        }
        let sample = Sample {
            power_mw: r.power_mw,
            die_temp: status::get().temp_asic,
            fan_pct: status::fan_pct(),
            over: over(&r),
        };
        let mut next = trial.tick(now_ms(), sample);
        if next == Next::ReadCounts {
            let counts = chain::read_counts(chain).await;
            next = trial.counts(now_ms(), &counts);
        }
        if let Next::Done(outcome) = next {
            return Ok(outcome);
        }
    }
}

/// Walks along the settings to try, the chips set up again when a domain
/// stopped, and keeps the points in the flash.
async fn walk(hw: &mut Hw, plan: Plan, mut writer: Writer) -> Result<(), DiagError> {
    chain::power_on(hw).await.map_err(DiagError::Chain)?;
    let Hw {
        uart,
        resetn,
        psu,
        flash,
        seed,
        ..
    } = hw;
    let mut jobs = Jobs {
        seed: *seed,
        sent: 0,
        next: Instant::now(),
    };
    let config = ChainConfig {
        vdd_mv: None,
        freq_mhz: None,
        ticket_difficulty: DIAG_TICKET,
        version_mask: 0x1FFF_E000,
    };
    let mut search = Search::new(plan);
    let mut points = 0u8;
    let mut failures = 0;
    while search.order().is_some() {
        let mut chain = match chain::set_up(&mut *uart, &mut *resetn, psu, &config).await {
            Ok(chain) => chain,
            Err(e) if failures < SETUP_RETRIES && !chain::unsafe_dies() => {
                defmt::warn!("diagnosis: {}, setting up again", e);
                failures += 1;
                continue;
            }
            Err(e) => return Err(DiagError::Chain(e)),
        };
        failures = 0;
        let mut drive = Drive::new();
        jobs.next = Instant::now();
        while let Some(order) = search.order() {
            if order.bring_up && drive.used {
                break;
            }
            update(|s| s.trying = Some(order.setting));
            let o = attempt(&mut chain, &mut drive, psu, order, &plan, &mut jobs).await?;
            let measured = search.report(o.verdict, &o.point);
            defmt::info!(
                "diagnosis: {=u16} MHz {=u16} mV {}: {=u32} mW, {=u32} GH/s, {=u32} ppm wrong, die {=i16} c°C, fan {=u8} %",
                order.setting.freq_mhz,
                order.setting.vdd_mv,
                match o.verdict {
                    _ if measured => defmt::intern!("measured"),
                    Verdict::Good => defmt::intern!("holds"),
                    Verdict::Weak => defmt::intern!("weak"),
                    Verdict::Dead => defmt::intern!("dead"),
                    Verdict::Limit => defmt::intern!("over a limit"),
                },
                o.point.power_mw,
                o.point.hashrate_ghs,
                o.point.errors_ppm,
                o.point.die_temp,
                o.point.fan_pct
            );
            if measured {
                writer
                    .point(flash, &o.point)
                    .map_err(|_| DiagError::Storage)?;
                POINTS.lock(|p| {
                    let mut p = p.borrow_mut();
                    let _ = p.push(o.point);
                    p.sort_unstable_by_key(|p| p.setting.freq_mhz);
                });
                points += 1;
                update(|s| s.points = points);
            }
        }
    }
    if points == 0 {
        return Err(DiagError::NoPoint);
    }
    writer.end(flash).map_err(|_| DiagError::Storage)
}

/// Runs a diagnosis until its end, an error or a command, which it returns.
/// The chips are left powered.
pub async fn diagnose(hw: &mut Hw, plan: Plan) -> (Option<Command>, bool) {
    let started = Instant::now();
    let count = async {
        let mut ticker = Ticker::every(Duration::from_secs(1));
        loop {
            ticker.next().await;
            update(|s| s.elapsed_s = started.elapsed().as_secs() as u32);
        }
    };
    let result = match Writer::new(&mut hw.flash) {
        Ok(writer) => {
            defmt::info!(
                "diagnosis {=u32}: {=u16} to {=u16} MHz",
                writer.run(),
                plan.freq_min_mhz,
                plan.freq_max_mhz
            );
            update(|s| s.run = writer.run());
            select(COMMANDS.receive(), select(walk(hw, plan, writer), count)).await
        }
        Err(_) => Either::Second(Either::First(Err(DiagError::Storage))),
    };
    let (command, error) = match result {
        Either::First(command) => {
            defmt::info!("diagnosis stopped");
            (Some(command), None)
        }
        Either::Second(Either::First(Ok(()))) => (None, None),
        Either::Second(Either::First(Err(e))) => {
            defmt::error!("diagnosis: {}", e);
            (None, Some(e))
        }
        Either::Second(Either::Second(())) => (None, None),
    };
    update(|s| {
        s.error = error;
        s.elapsed_s = started.elapsed().as_secs() as u32;
    });
    EXTRA_MV.lock(|e| e.set(0));
    load(&mut hw.flash);
    (command, error.is_none())
}
