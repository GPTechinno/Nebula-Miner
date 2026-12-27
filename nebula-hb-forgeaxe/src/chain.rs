//! The chain task: it owns the chips' serial line and reset, their supply
//! and the status lights. It powers the chain up and down on [`Command`]s,
//! sends it the jobs of [`JOBS`], publishes the nonces the chips find, and
//! keeps the supply's readings in the status. While it runs, the chain goes to
//! the setting for the power the control board allows ([`diag::setting`]), and
//! keeps to that power.

use core::{
    convert::Infallible,
    sync::atomic::{AtomicBool, Ordering},
};

use bm13xx_asic::{
    Asic as _,
    core_register::ClockDelayCtrlV3,
    pll::Pll,
    register::{ChipIdentification, NonceErrorCounter, NtickNonceCounter},
};
use bm13xx_chain::{Chain, Error};
use bm13xx_protocol::{
    command::{Command as Cmd, Destination},
    response::ResponseType,
};
use bm1370::{BM1370, BoardConfig};
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_rp::{
    gpio::Output,
    peripherals::PIO1,
    pio_programs::ws2812::{Grb, PioWs2812},
};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};
use embassy_time::{Delay, Duration, Instant, Timer, with_timeout};
use embedded_io_async::{Read as _, Write as _};
use fugit::HertzU64;
use heapless::Vec;
use nebula_diag::{Counts, Plan, Verdict, judge::judge};
use nebula_hicd::{ChainConfig, ChainError, Job, Setting, Share, ShareTopic, StartResult};
use postcard_rpc::{header::VarSeq, server::Sender};
use smart_leds::RGB8;

use crate::{
    app::AppTx,
    board::{
        ASIC_BAUDRATE, ASIC_CNT, ASIC_FAST_BAUDRATE, CHIPS, DIE_SENSOR_TIMEOUT, ENVELOPE,
        HEALTH_PERIOD, NOMINAL, RESET_ATTEMPTS, RESET_HOLD, RESET_PULSE, SETUP, TRIM_PERIOD,
    },
    diag,
    flash::Store,
    power::{Psu, Reading},
    status,
    uart::AsicUart,
};

pub enum Command {
    Start(ChainConfig),
    Stop,
    Diagnose(Plan),
}

pub static COMMANDS: Channel<CriticalSectionRawMutex, Command, 1> = Channel::new();
/// The answer to a [`Command::Start`].
pub static STARTED: Signal<CriticalSectionRawMutex, StartResult> = Signal::new();
/// The answer to a [`Command::Stop`].
pub static STOPPED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
pub static JOBS: Channel<CriticalSectionRawMutex, Job, 4> = Channel::new();
/// The chain runs, or a diagnosis does.
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

/// How long a noisy line is read before the chips are asked anyway.
const DRAIN_MOST: Duration = Duration::from_secs(1);
/// How often the responses are read.
const POLL: Duration = Duration::from_millis(5);
const TELEMETRY_PERIOD: Duration = Duration::from_secs(2);
/// The frequency goes to its setting by steps of this, kHz.
const RAMP_KHZ: u32 = 6_250;

/// The ring's LEDs.
pub const RING_LEDS: usize = 16;
const RING_IDLE: RGB8 = RGB8 { r: 0, g: 0, b: 8 };
const RING_STARTING: RGB8 = RGB8 { r: 16, g: 12, b: 0 };
const RING_HASHING: RGB8 = RGB8 { r: 0, g: 16, b: 0 };
const RING_DIAGNOSING: RGB8 = RGB8 { r: 12, g: 0, b: 16 };
const RING_ERROR: RGB8 = RGB8 { r: 16, g: 0, b: 0 };

pub type Ring = PioWs2812<'static, PIO1, 0, RING_LEDS, Grb>;

/// A status LED, lit when driven low.
pub struct Led(pub Output<'static>);

impl Led {
    fn set(&mut self, on: bool) {
        if on {
            self.0.set_low();
        } else {
            self.0.set_high();
        }
    }
}

pub struct Lights {
    pub ring: Ring,
    pub led_hashing: Led,
    pub led_error: Led,
}

impl Lights {
    async fn show(&mut self, color: RGB8) {
        self.ring.write(&[color; RING_LEDS]).await;
        self.led_hashing.set(color == RING_HASHING);
        self.led_error.set(color == RING_ERROR);
    }
}

pub struct Hw {
    pub uart: AsicUart,
    /// The chips' reset, active low.
    pub resetn: Output<'static>,
    pub psu: Psu,
    pub flash: Store,
    /// The board's own number.
    pub seed: u64,
    pub lights: Lights,
}

/// The chain has no busy line.
pub struct NoBusy;

impl embedded_hal::digital::ErrorType for NoBusy {
    type Error = Infallible;
}

impl embedded_hal::digital::OutputPin for NoBusy {
    fn set_low(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

/// The chips' settings on this board: the die diodes routed to the TMP464,
/// the strongest clock output drive on the domain's last chip, and the time a
/// core has for a version short enough at any frequency not to run into the
/// next chip's nonces, since the frequency moves while they hash.
fn bm1370() -> BM1370 {
    BM1370::new_with_board(BoardConfig {
        diode_vdd_mux_sel: Some(2),
        domain_end_clko_strength: 15,
        hash_counting_freq: Some(HertzU64::MHz(u64::from(ENVELOPE.freq_max_mhz))),
        clock_delay_pwth: pulse_width(SETUP.freq_mhz),
    })
}

/// The width of the cores' clock pulses, 0 to 7, that leaves the fewest wrong
/// hashes at a frequency: the wider the less supply they need, until one no
/// longer fits in the clock's period.
fn pulse_width(freq_mhz: u16) -> u8 {
    match freq_mhz {
        ..=300 => 7,
        301..=375 => 6,
        376..=475 => 5,
        _ => 4,
    }
}

#[embassy_executor::task]
pub async fn chain_task(mut hw: Hw, sender: Sender<AppTx>) {
    hw.resetn.set_low();
    if let Err(e) = hw.psu.init().await {
        defmt::warn!("TPS53647: {}", defmt::Debug2Format(&e));
    }
    hw.lights.show(RING_IDLE).await;
    let mut next = None;
    loop {
        let command = match next.take() {
            Some(c) => c,
            None => match select(COMMANDS.receive(), Timer::after(TELEMETRY_PERIOD)).await {
                Either::First(c) => c,
                Either::Second(()) => {
                    telemetry(&mut hw.psu).await;
                    continue;
                }
            },
        };
        // jobs only count while the chain runs
        while JOBS.try_receive().is_ok() {}
        BUSY.store(!matches!(command, Command::Stop), Ordering::Relaxed);
        match command {
            Command::Stop => {
                power_off(&mut hw).await;
                hw.lights.show(RING_IDLE).await;
                STOPPED.signal(());
            }
            Command::Start(_) | Command::Diagnose(_) => {
                let (then, ok) = match command {
                    Command::Start(config) => {
                        hw.lights.show(RING_STARTING).await;
                        run(&mut hw, config, &sender).await
                    }
                    Command::Diagnose(plan) => {
                        hw.lights.show(RING_DIAGNOSING).await;
                        diag::diagnose(&mut hw, plan).await
                    }
                    Command::Stop => (None, true),
                };
                power_off(&mut hw).await;
                status::update(|s| s.hashing = false);
                hw.lights
                    .show(if ok { RING_IDLE } else { RING_ERROR })
                    .await;
                BUSY.store(false, Ordering::Relaxed);
                if matches!(then, Some(Command::Stop)) {
                    STOPPED.signal(());
                } else {
                    next = then;
                }
            }
        }
    }
}

/// Reads the supply into the status.
pub async fn telemetry(psu: &mut Psu) -> Option<Reading> {
    status::chain_seen();
    if !psu.ready() {
        return None;
    }
    let r = psu.read().await.ok()?;
    status::update(|s| {
        s.vin_mv = r.vin_mv;
        s.vdd_mv = r.vout_mv;
        s.idd_ma = r.iout_ma;
        s.power_mw = Some(r.power_mw);
    });
    Some(r)
}

/// Whether the chips must go off: overheating, no temperature from them, or
/// no fan.
pub fn unsafe_dies() -> bool {
    if status::blind() {
        defmt::error!("no die temperature: stopping");
        return true;
    }
    status::overheat() || status::fan_stopped()
}

async fn power_off(hw: &mut Hw) {
    hw.resetn.set_low();
    status::set_powered(false);
    hw.psu.off().await;
}

pub fn serial<E>(_: Error<E, Infallible, Infallible>) -> ChainError {
    ChainError::Serial
}

/// Turns the chips' supply on, the chips in reset, and finds the dies' sensor.
pub async fn power_on(hw: &mut Hw) -> Result<(), ChainError> {
    let supply = |e| {
        defmt::error!("TPS53647: {}", defmt::Debug2Format(&e));
        ChainError::Power
    };
    if !hw.psu.ready() {
        hw.psu.init().await.map_err(supply)?;
    }
    if status::overheat() || status::fan_stopped() {
        defmt::warn!("too hot to start");
        return Err(ChainError::Power);
    }
    status::update(|s| {
        s.jobs = 0;
        s.nonces = 0;
        s.rx_dropped = 0;
        s.asic_cnt = 0;
    });
    hw.resetn.set_low();
    hw.psu.on(SETUP.vdd_mv).await.map_err(supply)?;
    status::set_powered(true);
    telemetry(&mut hw.psu).await;
    // looked for with the supply up, which may feed it
    let sensor = async {
        while !status::die_sensor() {
            Timer::after(POLL).await;
        }
    };
    if with_timeout(DIE_SENSOR_TIMEOUT, sensor).await.is_err() {
        defmt::error!("no die temperature sensor: not starting");
        return Err(ChainError::Power);
    }
    Ok(())
}

/// Resets the chips, supplied, and brings them to [`SETUP`], watched
/// meanwhile.
pub async fn set_up<'a>(
    uart: &'a mut AsicUart,
    resetn: &'a mut Output<'static>,
    psu: &mut Psu,
    config: &ChainConfig,
) -> Result<AsicChain<'a>, ChainError> {
    resetn.set_low();
    // their diodes are routed out once they are set up
    status::die_seen();
    psu.set(SETUP.vdd_mv).await.map_err(|_| ChainError::Power)?;
    uart.0.set_baudrate(ASIC_BAUDRATE);
    let watch = async {
        loop {
            Timer::after(TELEMETRY_PERIOD).await;
            telemetry(psu).await;
            if unsafe_dies() {
                return;
            }
        }
    };
    let chain = match select(start(uart, resetn, config), watch).await {
        Either::First(chain) => chain?,
        Either::Second(()) => return Err(ChainError::Power),
    };
    status::update(|s| {
        s.asic_cnt = chain.asic_cnt as u8;
        s.freq_mhz = SETUP.freq_mhz;
    });
    Ok(chain)
}

/// What the chips' PLL makes of `khz`; `None` if nothing within 1 MHz of it,
/// where the driver takes the closest, which may be over it.
fn pll_khz(khz: u32) -> Option<u32> {
    let crystal = HertzU64::MHz(25);
    let mut pll = Pll::default();
    pll.set_frequency(crystal, 0, HertzU64::kHz(u64::from(khz)), false);
    let made = pll.frequency(crystal, 0).to_kHz() as u32;
    (made.abs_diff(khz) < 1000).then_some(made)
}

/// The next frequency to ask the chips for, at most a step from `made`, which
/// they run at, towards `goal`, and what they make of it.
fn next_khz(made: u32, goal: u32) -> (u32, u32) {
    // `made` is rounded to the kHz, and the driver splits a longer step
    let step = RAMP_KHZ - 1;
    let (least, most) = (made.saturating_sub(step), made + step);
    let asked = if goal < least {
        (least..made).step_by(500).find(|&k| pll_khz(k).is_some())
    } else if goal > most {
        (made..=most)
            .rev()
            .step_by(500)
            .find(|&k| pll_khz(k).is_some())
    } else {
        None
    }
    .unwrap_or(goal);
    (asked, pll_khz(asked).unwrap_or(made))
}

/// Where the chain is, and the setting it goes to.
pub struct Drive {
    vdd_mv: u16,
    /// The frequency asked, and what the chips make of it.
    khz: u32,
    made_khz: u32,
    pulse_width: u8,
    goal: Setting,
    /// The chips ran at a setting since they were set up.
    pub used: bool,
}

impl Drive {
    /// The chips just set up.
    pub fn new() -> Self {
        Self {
            vdd_mv: SETUP.vdd_mv,
            khz: u32::from(SETUP.freq_mhz) * 1000,
            made_khz: u32::from(SETUP.freq_mhz) * 1000,
            pulse_width: pulse_width(SETUP.freq_mhz),
            goal: SETUP,
            used: false,
        }
    }

    /// Goes to `goal`, at the closest frequency under its own that the chips
    /// make.
    pub fn go(&mut self, mut goal: Setting) {
        while goal.freq_mhz > ENVELOPE.freq_min_mhz
            && pll_khz(u32::from(goal.freq_mhz) * 1000).is_none()
        {
            goal.freq_mhz -= 1;
        }
        self.goal = goal;
        status::set_die_target(goal.die_target);
    }

    pub fn goal(&self) -> Setting {
        self.goal
    }

    fn goal_khz(&self) -> u32 {
        u32::from(self.goal.freq_mhz) * 1000
    }

    pub fn there(&self) -> bool {
        self.vdd_mv == self.goal.vdd_mv && self.khz == self.goal_khz()
    }

    /// One step towards the goal, about half a second: the frequency down
    /// first, then the supply, then the frequency up, so that the chips never
    /// run on less than their setting's supply.
    pub async fn step(
        &mut self,
        chain: &mut AsicChain<'_>,
        psu: &mut Psu,
    ) -> Result<(), ChainError> {
        let goal = self.goal_khz();
        if self.vdd_mv != self.goal.vdd_mv && self.khz <= goal {
            psu.set(self.goal.vdd_mv)
                .await
                .map_err(|_| ChainError::Power)?;
            self.vdd_mv = self.goal.vdd_mv;
        } else if self.khz != goal {
            let (khz, made) = next_khz(self.made_khz, goal);
            // never wider than the faster of the two clocks bears
            self.set_pulse_width(chain, self.made_khz.max(made)).await?;
            chain
                .set_hash_freq(HertzU64::kHz(u64::from(khz)))
                .await
                .map_err(serial)?;
            self.khz = khz;
            self.made_khz = made;
            self.set_pulse_width(chain, made).await?;
            status::update(|s| s.freq_mhz = ((made + 500) / 1000) as u16);
        }
        Ok(())
    }

    /// Gives every core the pulse width for a clock of `khz`.
    async fn set_pulse_width(
        &mut self,
        chain: &mut AsicChain<'_>,
        khz: u32,
    ) -> Result<(), ChainError> {
        let width = pulse_width((khz / 1000) as u16);
        if width != self.pulse_width {
            let control = *ClockDelayCtrlV3(0).set_pwth(width);
            for chip in 0..chain.asic_cnt {
                chain
                    .write_core_register(chip, None, control)
                    .await
                    .map_err(serial)?;
            }
            self.pulse_width = width;
        }
        Ok(())
    }
}

/// Reads the chips' hash counters; `None` for a chip that does not answer
/// twice.
pub async fn read_counts(chain: &mut AsicChain<'_>) -> Vec<Option<Counts>, ASIC_CNT> {
    let mut all = Vec::new();
    for i in 0..ASIC_CNT {
        let mut counts = None;
        for _ in 0..2 {
            counts = chip_counts(chain, i).await;
            if counts.is_some() {
                break;
            }
        }
        let _ = all.push(counts);
    }
    all
}

async fn chip_counts(chain: &mut AsicChain<'_>, chip: usize) -> Option<Counts> {
    let mut counts = Counts::default();
    let domains = chain.read_hash_domain_counters(chip).await.ok()??;
    for (d, value) in counts.domains.iter_mut().zip(domains) {
        *d = value;
    }
    counts.valid = chain
        .read_register(chip, NtickNonceCounter::ADDR)
        .await
        .ok()??;
    counts.errors = chain
        .read_register(chip, NonceErrorCounter::ADDR)
        .await
        .ok()??;
    Some(counts)
}

/// Sends the chips a job; its id in the chain.
pub async fn send(
    chain: &mut AsicChain<'_>,
    job: &Job,
) -> Result<u8, Error<embassy_rp::uart::Error, Infallible, Infallible>> {
    // bm13xx-chain takes the hashes in display order
    let mut prev = job.prev_hash;
    prev.reverse();
    let mut root = job.merkle_root;
    root.reverse();
    chain
        .send_job(job.version, prev, root, job.nbits, job.ntime)
        .await
}

/// The setting the chain goes to: the control board's when it gives one, else
/// the one for the power it allows, else the board's own.
fn goal(config: &ChainConfig) -> Setting {
    if config.vdd_mv.is_some() || config.freq_mhz.is_some() {
        Setting {
            vdd_mv: config.vdd_mv.unwrap_or(NOMINAL.vdd_mv),
            freq_mhz: config.freq_mhz.unwrap_or(NOMINAL.freq_mhz),
            die_target: NOMINAL.die_target,
        }
    } else {
        diag::setting().unwrap_or(NOMINAL)
    }
}

/// Whether the chain follows the power allowed.
fn steered(config: &ChainConfig) -> bool {
    config.vdd_mv.is_none() && config.freq_mhz.is_none() && diag::setting().is_some()
}

/// What the chain does at its setting, since it got there.
struct Watch {
    since: Instant,
    power_sum: u64,
    readings: u32,
    /// The counters, when they were read.
    counts: Option<(Instant, Vec<Option<Counts>, ASIC_CNT>)>,
    next_counts: Instant,
    weak: u8,
    /// Whether a chip did not answer the last time.
    silent: bool,
}

impl Watch {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            since: now,
            power_sum: 0,
            readings: 0,
            counts: None,
            next_counts: now + Duration::from_secs(5),
            weak: 0,
            silent: false,
        }
    }

    /// The setting closer to the power allowed, now and then.
    fn trim(&mut self, freq_mhz: u16, power_mw: u32) -> Option<Setting> {
        self.power_sum += u64::from(power_mw);
        self.readings += 1;
        if self.since.elapsed() < TRIM_PERIOD {
            return None;
        }
        let power = (self.power_sum / u64::from(self.readings)) as u32;
        self.since = Instant::now();
        self.power_sum = 0;
        self.readings = 0;
        diag::trim(freq_mhz, power)
    }

    /// How the chips do at `freq_mhz`, now and then.
    async fn health(&mut self, chain: &mut AsicChain<'_>, freq_mhz: u16) -> Option<Verdict> {
        if Instant::now() < self.next_counts {
            return None;
        }
        let counts = read_counts(chain).await;
        let now = Instant::now();
        self.next_counts = now + HEALTH_PERIOD;
        // answers can be lost among the nonces: asked again soon
        let silent = counts.iter().any(Option::is_none);
        if silent && !self.silent {
            defmt::warn!("a chip did not answer");
            self.silent = true;
            self.next_counts = now + Duration::from_secs(5);
            return None;
        }
        self.silent = silent;
        let before = self.counts.replace((now, counts.clone()));
        let (at, before) = before?;
        let rose: Vec<Option<Counts>, ASIC_CNT> = counts
            .iter()
            .zip(before)
            .map(|(now, before)| Some((*now)?.since(&before?)))
            .collect();
        let seconds = (now - at).as_millis() as f32 / 1000.0;
        let ghs = CHIPS.ghs_per_mhz * f32::from(freq_mhz);
        let wrong = diag::wrong_ppm(freq_mhz);
        let j = judge(&rose, CHIPS.domains, ghs, seconds, wrong);
        defmt::info!(
            "{=u32} GH/s, {=u32} ppm wrong",
            j.hashrate_ghs as u32,
            j.errors_ppm
        );
        Some(j.verdict)
    }
}

/// Runs the chain until a command, an error or overheating; returns the
/// command, and false after an error.
async fn run(hw: &mut Hw, config: ChainConfig, sender: &Sender<AppTx>) -> (Option<Command>, bool) {
    if let Err(e) = power_on(hw).await {
        STARTED.signal(Err(e));
        return (None, false);
    }
    let Hw {
        uart,
        resetn,
        psu,
        lights,
        ..
    } = hw;
    let mut chain = match set_up(uart, resetn, psu, &config).await {
        Ok(chain) => chain,
        Err(e) => {
            defmt::error!("chain: {}", e);
            STARTED.signal(Err(e));
            return (None, false);
        }
    };
    let asic_cnt = chain.asic_cnt;
    let mut drive = Drive::new();
    drive.go(goal(&config));
    defmt::info!("{=usize} chips, going to {}", asic_cnt, drive.goal());
    status::update(|s| s.hashing = true);
    STARTED.signal(Ok(asic_cnt as u8));
    lights.show(RING_HASHING).await;

    // the job sent under each chain job id: its id and version
    let mut book = [None::<(u32, u32)>; 32];
    let chip = bm1370();
    let mask = config.version_mask;
    let mut seq = 0u32;
    let mut next_telemetry = Instant::now() + TELEMETRY_PERIOD;
    let mut watch = Watch::new();
    // the chips hash once they have a job
    let mut working = false;
    diag::TARGET_CHANGED.reset();
    loop {
        match select4(
            COMMANDS.receive(),
            JOBS.receive(),
            diag::TARGET_CHANGED.wait(),
            Timer::after(POLL),
        )
        .await
        {
            Either4::First(c) => return (Some(c), true),
            Either4::Second(job) => {
                if job.clean {
                    book = [None; 32];
                }
                match send(&mut chain, &job).await {
                    Ok(id) => {
                        book[usize::from(id) % book.len()] = Some((job.id, job.version));
                        status::update(|s| s.jobs = s.jobs.wrapping_add(1));
                        if !working {
                            working = true;
                            watch = Watch::new();
                        }
                    }
                    Err(_) => return (None, false),
                }
            }
            Either4::Third(()) => {
                drive.go(goal(&config));
                defmt::info!("going to {}", drive.goal());
            }
            Either4::Fourth(()) => {}
        }
        loop {
            match chain.poll_response().await {
                Ok(Some(ResponseType::JobVer(j))) => {
                    let Some((job_id, version)) = book.get(j.job_id).copied().flatten() else {
                        continue;
                    };
                    let share = Share {
                        job_id,
                        version: (version & !mask) | (j.version_bit & mask),
                        nonce: j.nonce,
                        chip: chip
                            .nonce_chip_index(j.nonce, true, asic_cnt, chain.asic_addr_interval)
                            .map(|c| c as u8),
                    };
                    status::update(|s| s.nonces = s.nonces.wrapping_add(1));
                    seq = seq.wrapping_add(1);
                    let _ = sender
                        .publish::<ShareTopic>(VarSeq::from(seq), &share)
                        .await;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => return (None, false),
            }
        }
        if !drive.there() {
            if let Err(e) = drive.step(&mut chain, psu).await {
                defmt::error!("chain: {}", e);
                return (None, false);
            }
            watch = Watch::new();
        }
        if Instant::now() >= next_telemetry {
            next_telemetry = Instant::now() + TELEMETRY_PERIOD;
            let dropped = chain.rx_dropped_bytes() as u32;
            status::update(|s| s.rx_dropped = dropped);
            let reading = telemetry(psu).await;
            if unsafe_dies() {
                return (None, false);
            }
            if !working || !drive.there() {
                continue;
            }
            let at = drive.goal();
            if steered(&config)
                && let Some(r) = reading
                && let Some(setting) = watch.trim(at.freq_mhz, r.power_mw)
            {
                defmt::info!("{=u32} mW: going to {}", r.power_mw, setting);
                drive.go(setting);
            }
            match watch.health(&mut chain, at.freq_mhz).await {
                Some(Verdict::Good) => watch.weak = 0,
                Some(Verdict::Weak) => watch.weak += 1,
                Some(Verdict::Dead) if steered(&config) => {
                    // a stopped domain needs a reset: the control board
                    // starts the chain again
                    defmt::error!("a hash domain stopped");
                    diag::more_supply(at);
                    return (None, false);
                }
                Some(Verdict::Dead) => defmt::error!("a hash domain stopped"),
                Some(Verdict::Limit) | None => {}
            }
            if watch.weak >= 2 {
                watch.weak = 0;
                defmt::warn!("the chips make errors");
                if steered(&config)
                    && let Some(setting) = diag::more_supply(at)
                {
                    defmt::info!("going to {}", setting);
                    drive.go(setting);
                }
            }
        }
    }
}

pub type AsicChain<'a> = Chain<BM1370, &'a mut AsicUart, NoBusy, &'a mut Output<'static>, Delay>;

/// Reads the line until it stays quiet for `quiet`, a second at most, and
/// tells whether anything came. A line error does not end it: what came
/// before and after one is still in the buffer.
async fn drain(uart: &mut AsicUart, quiet: Duration) -> bool {
    let mut buf = [0u8; 64];
    let mut any = false;
    let end = Instant::now() + DRAIN_MOST;
    while Instant::now() < end {
        match with_timeout(quiet, uart.read(&mut buf)).await {
            Ok(Ok(_)) => any = true,
            Ok(Err(_)) => {}
            Err(_) => break,
        }
    }
    any
}

/// Whether a chip answers a read of the identification.
async fn answers(uart: &mut AsicUart) -> bool {
    // what the reset left on the line
    drain(uart, Duration::from_millis(5)).await;
    let cmd = Cmd::read_reg(ChipIdentification::ADDR, Destination::All);
    if uart.write_all(&cmd).await.is_err() {
        return false;
    }
    // the answers are left to the chain's own enumeration, which asks again
    drain(uart, Duration::from_millis(200)).await
}

/// Brings the chips out of reset, until one answers.
async fn wake(uart: &mut AsicUart, resetn: &mut Output<'static>) {
    Timer::after(RESET_HOLD).await;
    for attempt in 1..=RESET_ATTEMPTS {
        // out of reset the dies read only once a chip is set up
        status::die_seen();
        resetn.set_high();
        for wait in [Duration::from_millis(10), RESET_HOLD] {
            Timer::after(wait).await;
            if answers(uart).await {
                return;
            }
        }
        defmt::warn!("no chip answers, attempt {=usize}", attempt);
        if attempt < RESET_ATTEMPTS {
            resetn.set_low();
            Timer::after(RESET_PULSE).await;
        }
    }
}

/// Enumerates the chips and brings them to [`SETUP`]'s frequency.
async fn start<'a>(
    uart: &'a mut AsicUart,
    resetn: &'a mut Output<'static>,
    config: &ChainConfig,
) -> Result<AsicChain<'a>, ChainError> {
    wake(uart, resetn).await;
    let mut chain = Chain::enumerate(bm1370(), uart, NoBusy, resetn, Delay)
        .await
        .map_err(|e| match e {
            Error::EmptyChain => ChainError::NoChip,
            _ => ChainError::Serial,
        })?;
    if chain.asic_cnt < ASIC_CNT {
        return Err(ChainError::MissingChips {
            found: chain.asic_cnt as u8,
        });
    }
    // answers left over from an earlier read, counted twice
    if chain.asic_cnt > ASIC_CNT {
        defmt::warn!("{=usize} chips counted", chain.asic_cnt);
        return Err(ChainError::Serial);
    }
    chain.init(config.ticket_difficulty).await.map_err(serial)?;
    // also programs the domain's relays and its last chip's clock output
    chain
        .change_baudrate(ASIC_FAST_BAUDRATE)
        .await
        .map_err(serial)?;
    chain.reset_all_cores().await.map_err(serial)?;
    chain
        .set_hash_freq(HertzU64::MHz(u64::from(SETUP.freq_mhz)))
        .await
        .map_err(serial)?;
    // also with a mask of 0: the jobs then carry the block header
    chain
        .enable_version_rolling(config.version_mask)
        .await
        .map_err(serial)?;
    Ok(chain)
}
