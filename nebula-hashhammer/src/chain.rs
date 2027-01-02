//! The chain task: it owns the board's connection, the chips' serial line
//! and reset, and their supply. It connects to the board once its supply is
//! up (and lets go of it when it goes), powers the chain up and down on
//! [`Command`]s, sends it the jobs of [`JOBS`], gives the nonces the chips
//! find to [`SHARES`], and keeps the supply's readings in the status.

use core::convert::Infallible;

use bm13xx_asic::{Asic as _, register::ChipIdentification};
use bm13xx_chain::{Baud as _, Chain, Error};
use bm13xx_protocol::{
    command::{Command as Cmd, Destination},
    response::ResponseType,
};
use bm1370::{BM1370, BoardConfig};
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};
use embassy_time::{Delay, Duration, Instant, Timer, with_timeout};
use embedded_io_async::{Read, Write as _};
use fugit::HertzU64;
use nebula_hicd::{ChainConfig, ChainError, Job, Share, StartResult};
use pca9555::Pca9555;

use crate::{
    Module,
    board::{
        ASIC_BAUDRATE, ASIC_FAST_BAUDRATE, FREQ_MHZ, Model, RESET_ATTEMPTS, RESET_HOLD,
        RESET_PULSE, TCA9535, VDD_MV,
    },
    bus::{self, BusMutex},
    cooling, dies, dies_v3,
    diodes::{self, Calibration},
    expander,
    link::Link,
    module::drive,
    power::Psu,
    status,
    uart::Line,
};

pub enum Command {
    Start(ChainConfig),
    Stop,
}

pub static COMMANDS: Channel<CriticalSectionRawMutex, Command, 1> = Channel::new();
/// The answer to a [`Command::Start`].
pub static STARTED: Signal<CriticalSectionRawMutex, StartResult> = Signal::new();
/// The answer to a [`Command::Stop`].
pub static STOPPED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
pub static JOBS: Channel<CriticalSectionRawMutex, Job, 4> = Channel::new();
/// The nonces the chips found, for the control board: dropped when it does
/// not take them, the chain never waits for it.
pub static SHARES: Channel<CriticalSectionRawMutex, Share, 32> = Channel::new();

/// How often the responses are read.
const POLL: Duration = Duration::from_millis(5);
const TELEMETRY_PERIOD: Duration = Duration::from_secs(2);
/// How long what is left on the serial line is read before the chips are
/// asked.
const DRAIN_MOST: Duration = Duration::from_secs(1);
/// Readings of the diodes, [`diodes::STEADY_FOR`] apart, that the dies have
/// to settle.
const SETTLE_READINGS: usize = 20;
/// The step of the chips' frequency.
const FREQ_STEP_KHZ: u32 = 6_250;

pub struct Hw<M: Module> {
    pub bus: &'static BusMutex<M>,
    pub link: Link<M::Output>,
    pub uart: M::Uart,
    pub psu: Psu<M>,
}

/// The board: off (or unknown), or connected.
#[derive(Clone, Copy, PartialEq, defmt::Format)]
enum Board {
    Off,
    Linked(Model),
}

/// The chain's busy line, where the board has one, stays low
/// ([`crate::link::Lines::busy`]).
struct NoBusy;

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

/// The chips' settings on this board, for chips that run at `freq_mhz`: the
/// die diodes routed out to the board, the strongest clock output
/// drive on the domain's last chip.
fn bm1370(freq_mhz: u16) -> BM1370 {
    BM1370::new_with_board(BoardConfig {
        diode_vdd_mux_sel: Some(2),
        domain_end_clko_strength: 15,
        clock_delay_pwth: pulse_width(freq_mhz),
        ..BoardConfig::default()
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

/// The board whose bus this module has just taken, by its dies' sensor: a
/// v3's TMP468, whose expander's P10 then tells its chips, or a v2's ADS1115.
async fn identify<M: Module>(bus: &'static BusMutex<M>) -> Option<Model> {
    if dies_v3::present::<M>(bus).await {
        // reads its pin alone: the expander's driver is the two tasks'
        let mut expander = Pca9555::new(bus::device::<M>(bus), TCA9535);
        let eight = expander.split().pin8.is_high().await.ok()?;
        Some(if eight { Model::X8V3 } else { Model::X4V3 })
    } else if diodes::present::<M>(bus).await {
        Some(Model::X4V2)
    } else {
        None
    }
}

/// Lets go of the board's lines, its supply gone.
fn release<M: Module>(hw: &mut Hw<M>) {
    M::drive_tx(false);
    hw.link.release();
}

/// Connects to a board whose supply came up and finds which it is; lets go
/// of one whose supply went.
async fn supervise<M: Module>(hw: &mut Hw<M>, board: &mut Board) {
    status::chain_seen();
    let powered = bus::board_powered::<M>(hw.bus).await;
    match (*board, powered) {
        (Board::Off, true) => {
            hw.link.connect().await;
            // tried again: a chip may hold the bus after a restart in the
            // middle of a transfer
            let Some(model) = identify::<M>(hw.bus).await else {
                defmt::error!("the board's 3.3 V is up, no known board answers");
                hw.link.release();
                return;
            };
            // the expander's pins are set up for the first board seen
            if status::model().is_some_and(|last| last != model) {
                defmt::warn!("another board: restarting");
                M::restart();
            }
            hw.link.set_model(model);
            // the supplies' enables driven low before anything else: they
            // keep their level when the module restarts
            if let Err(e) = hw.psu.connect(model).await {
                expander::restart::<M>(e);
            }
            M::drive_tx(true);
            defmt::info!("{=str} connected", model.name());
            *board = Board::Linked(model);
            status::set_model(model);
            status::set_linked(true);
            if let Err(e) = hw.psu.init().await {
                defmt::warn!("TPS53647: {}", defmt::Debug2Format(&e));
            }
        }
        (Board::Linked(model), true) if dies::present::<M>(model, hw.bus).await => {}
        (Board::Off, false) => {}
        (Board::Linked(_), _) => {
            defmt::warn!("board supply gone");
            release(hw);
            hw.psu.forget();
            status::set_linked(false);
            status::set_powered(false);
            *board = Board::Off;
        }
    }
}

/// Runs for ever.
pub async fn run<M: Module>(mut hw: Hw<M>) -> ! {
    release(&mut hw);
    let mut board = Board::Off;
    // now: a restart may have left the chips powered
    supervise(&mut hw, &mut board).await;
    let mut next = None;
    loop {
        let command = match next.take() {
            Some(c) => c,
            None => match select(COMMANDS.receive(), Timer::after(TELEMETRY_PERIOD)).await {
                Either::First(c) => c,
                Either::Second(()) => {
                    supervise(&mut hw, &mut board).await;
                    if board != Board::Off {
                        telemetry(&mut hw.psu).await;
                    }
                    continue;
                }
            },
        };
        // jobs only count while the chain runs
        JOBS.clear();
        match command {
            Command::Stop => {
                if let Board::Linked(model) = board {
                    power_off(&mut hw, model).await;
                }
                STOPPED.signal(());
            }
            Command::Start(config) => {
                supervise(&mut hw, &mut board).await;
                let Board::Linked(model) = board else {
                    defmt::warn!("no board to start");
                    STARTED.signal(Err(ChainError::Power));
                    continue;
                };
                let then = mine(&mut hw, model, config).await;
                power_off(&mut hw, model).await;
                status::update(|s| s.hashing = false);
                supervise(&mut hw, &mut board).await;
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
async fn telemetry<M: Module>(psu: &mut Psu<M>) {
    status::chain_seen();
    if !psu.ready() {
        return;
    }
    if let Ok(r) = psu.read().await {
        status::update(|s| {
            s.vin_mv = r.vin_mv;
            s.vdd_mv = r.vout_mv;
            s.idd_ma = r.iout_ma;
            s.power_mw = Some(r.power_mw);
            s.temp_right = r.temp;
        });
    }
}

/// The serial line and the chips' reset first, then their supplies, if the
/// board still has its own: one whose supply went for a moment no longer
/// answers, the token that selects it being gone.
async fn power_off<M: Module>(hw: &mut Hw<M>, model: Model) {
    status::chain_seen();
    hw.link.reset_low();
    status::set_powered(false);
    if dies::present::<M>(model, hw.bus).await
        && let Err(e) = hw.psu.off().await
    {
        expander::restart::<M>(e);
    }
}

fn serial<E>(_: Error<E, Infallible, Infallible>) -> ChainError {
    ChainError::Serial
}

/// Whether the chips must go off: overheating, a die not read, no fan, the
/// board's supply gone, or the chips' own, turned off by the regulator.
async fn must_stop<M: Module>(bus: &'static BusMutex<M>, psu: &mut Psu<M>) -> bool {
    if status::blind() {
        defmt::error!("a die's temperature is missing: stopping");
        return true;
    }
    if status::overheat() || status::fan_stopped() {
        return true;
    }
    if !bus::board_powered::<M>(bus).await {
        defmt::error!("board supply gone");
        return true;
    }
    if !psu.output_up().await {
        defmt::error!("the regulator turned its output off: stopping");
        return true;
    }
    false
}

/// Reads the supply until the chips must go off.
async fn watch<M: Module>(bus: &'static BusMutex<M>, psu: &mut Psu<M>) {
    loop {
        telemetry(psu).await;
        if must_stop::<M>(bus, psu).await {
            return;
        }
        Timer::after(TELEMETRY_PERIOD).await;
    }
}

/// Turns the chips' supply on, the chips in reset and the fan turning.
async fn power_on<M: Module>(hw: &mut Hw<M>, vdd_mv: u16) -> Result<(), ChainError> {
    let supply = |e| {
        defmt::error!("TPS53647: {}", defmt::Debug2Format(&e));
        ChainError::Power
    };
    if !hw.psu.ready() {
        hw.psu.init().await.map_err(supply)?;
    }
    if status::overheat() {
        defmt::warn!("too hot to start");
        return Err(ChainError::Power);
    }
    hw.link.reset_low();
    // never a core supply without full cooling
    if !cooling::spin_up().await {
        defmt::error!("no fan or no die sensor: no supply");
        return Err(ChainError::Power);
    }
    status::chain_seen();
    // before the supply, so that nothing is missed of it
    status::set_powered(true);
    hw.psu.on(vdd_mv).await.map_err(supply)?;
    telemetry(&mut hw.psu).await;
    // the supplies up: the level shifter may drive the chips
    hw.link.serial_on();
    Ok(())
}

/// Runs the chain until a command, an error, overheating or the board's
/// supply going; returns the command.
async fn mine<M: Module>(hw: &mut Hw<M>, model: Model, config: ChainConfig) -> Option<Command> {
    // the board's own settings unless given
    let vdd_mv = config.vdd_mv.unwrap_or(VDD_MV);
    let asked_khz = u32::from(config.freq_mhz.unwrap_or(FREQ_MHZ)) * 1000;
    let freq_khz = (asked_khz + FREQ_STEP_KHZ / 2) / FREQ_STEP_KHZ * FREQ_STEP_KHZ;
    status::update(|s| {
        s.jobs = 0;
        s.nonces = 0;
        s.rx_dropped = 0;
        s.asic_cnt = 0;
        s.freq_mhz = 0;
    });
    if let Err(e) = power_on(hw, vdd_mv).await {
        STARTED.signal(Err(e));
        return None;
    }
    let Hw {
        bus,
        link,
        uart,
        psu,
    } = hw;
    // the chips' set-up and their ramp take about a minute: watched, and
    // ended by a command
    let mut chain = match select3(
        start::<M>(Line::new(uart), link.reset(), model, &config, freq_khz),
        watch::<M>(bus, psu),
        COMMANDS.receive(),
    )
    .await
    {
        Either3::First(Ok(chain)) => chain,
        Either3::First(Err(e)) => {
            defmt::error!("chain: {}", e);
            STARTED.signal(Err(e));
            return None;
        }
        Either3::Second(()) => {
            STARTED.signal(Err(ChainError::Power));
            return None;
        }
        Either3::Third(c) => {
            STARTED.signal(Err(ChainError::Power));
            return Some(c);
        }
    };
    let asic_cnt = chain.asic_cnt;
    let freq_mhz = (freq_khz / 1000) as u16;
    defmt::info!(
        "{=usize} chips at {=u32} kHz, {=f32} GH/s expected",
        asic_cnt,
        freq_khz,
        chain.theoretical_hashrate_ghs()
    );
    status::update(|s| {
        s.hashing = true;
        s.asic_cnt = asic_cnt as u8;
        s.freq_mhz = freq_mhz;
    });
    telemetry(psu).await;
    STARTED.signal(Ok(asic_cnt as u8));

    // the job sent under each chain job id: its id and version
    let mut book = [None::<(u32, u32)>; 32];
    let chip = bm1370(freq_mhz);
    let mask = config.version_mask;
    let mut lost = 0u32;
    let mut next_telemetry = Instant::now() + TELEMETRY_PERIOD;
    loop {
        match select3(COMMANDS.receive(), JOBS.receive(), Timer::after(POLL)).await {
            Either3::First(c) => return Some(c),
            Either3::Second(job) => {
                if job.clean {
                    book = [None; 32];
                }
                // bm13xx-chain takes the hashes in display order
                let mut prev = job.prev_hash;
                prev.reverse();
                let mut root = job.merkle_root;
                root.reverse();
                match chain
                    .send_job(job.version, prev, root, job.nbits, job.ntime)
                    .await
                {
                    Ok(id) => {
                        book[usize::from(id) % book.len()] = Some((job.id, job.version));
                        status::update(|s| s.jobs = s.jobs.wrapping_add(1));
                    }
                    Err(_) => {
                        defmt::error!("the serial line failed under a job");
                        return None;
                    }
                }
            }
            Either3::Third(()) => {}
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
                    if SHARES.try_send(share).is_err() {
                        lost += 1;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    defmt::error!("the serial line failed");
                    return None;
                }
            }
        }
        if Instant::now() >= next_telemetry {
            next_telemetry += TELEMETRY_PERIOD;
            let dropped = chain.rx_dropped_bytes() as u32;
            status::update(|s| s.rx_dropped = dropped);
            if lost > 0 {
                defmt::warn!("{=u32} nonces the control board did not take", lost);
                lost = 0;
            }
            telemetry(psu).await;
            if must_stop::<M>(bus, psu).await {
                return None;
            }
        }
    }
}

type AsicChain<'a, M> =
    Chain<BM1370, Line<'a, <M as Module>::Uart>, NoBusy, &'a mut <M as Module>::Output, Delay>;

/// Reads the line until it stays quiet for `quiet`, a second at most, and
/// tells how many bytes came. A line error does not end it: what came before
/// and after one is still in the buffer.
async fn drain<U: Read>(uart: &mut U, quiet: Duration) -> usize {
    let mut buf = [0u8; 64];
    let mut bytes = 0;
    let end = Instant::now() + DRAIN_MOST;
    while Instant::now() < end {
        match with_timeout(quiet, uart.read(&mut buf)).await {
            Ok(Ok(n)) => bytes += n,
            Ok(Err(_)) => {}
            Err(_) => break,
        }
    }
    bytes
}

/// Whether a chip answers a read of the identification.
async fn answers<M: Module>(uart: &mut Line<'_, M::Uart>) -> bool {
    // what the reset left on the line
    let noise = drain(uart, Duration::from_millis(5)).await;
    let cmd = Cmd::read_reg(ChipIdentification::ADDR, Destination::All);
    if uart.write_all(&cmd).await.is_err() {
        return false;
    }
    // the answers are left to the chain's own enumeration, which asks again
    let bytes = drain(uart, Duration::from_millis(200)).await;
    defmt::info!(
        "{=usize} bytes on the line, then {=usize} to an identification",
        noise,
        bytes
    );
    bytes > 0
}

/// Brings the chips out of reset, until one answers.
async fn wake<M: Module>(uart: &mut Line<'_, M::Uart>, resetn: &mut M::Output) {
    Timer::after(RESET_HOLD).await;
    for attempt in 1..=RESET_ATTEMPTS {
        // out of reset the dies read only once a chip is set up
        status::dies_seen();
        drive(resetn, true);
        for wait in [Duration::from_millis(10), RESET_HOLD] {
            Timer::after(wait).await;
            if answers::<M>(uart).await {
                return;
            }
        }
        defmt::warn!("no chip answers, attempt {=usize}", attempt);
        if attempt < RESET_ATTEMPTS {
            drive(resetn, false);
            Timer::after(RESET_PULSE).await;
        }
    }
}

/// Brings the chips out of reset, enumerates them, sets them up and ramps
/// them to `freq_khz`, the dies' readings readied while they idle.
async fn start<'a, M: Module>(
    mut uart: Line<'a, M::Uart>,
    resetn: &'a mut M::Output,
    model: Model,
    config: &ChainConfig,
    freq_khz: u32,
) -> Result<AsicChain<'a, M>, ChainError> {
    uart.set_baudrate(ASIC_BAUDRATE);
    wake::<M>(&mut uart, resetn).await;
    let asic = bm1370((freq_khz / 1000) as u16);
    let mut chain = Chain::enumerate(asic, uart, NoBusy, resetn, Delay)
        .await
        .map_err(|e| match e {
            Error::EmptyChain => ChainError::NoChip,
            _ => ChainError::Serial,
        })?;
    if chain.asic_cnt < model.asic_cnt() {
        return Err(ChainError::MissingChips {
            found: chain.asic_cnt as u8,
        });
    }
    // answers left over from an earlier read, counted twice
    if chain.asic_cnt > model.asic_cnt() {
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
    // the diodes routed out, the chips idle
    for reading in 1.. {
        match cooling::calibrate().await {
            Calibration::Done => break,
            Calibration::Unread => {
                defmt::error!("die diodes unread: no temperature, no hashing");
                return Err(ChainError::Power);
            }
            Calibration::Settling if reading > SETTLE_READINGS => {
                defmt::warn!("the dies do not settle: their diodes taken as they are");
                break;
            }
            Calibration::Settling => Timer::after(diodes::STEADY_FOR).await,
        }
    }
    chain
        .set_hash_freq(HertzU64::kHz(u64::from(freq_khz)))
        .await
        .map_err(serial)?;
    // also with a mask of 0: the jobs then carry the block header
    chain
        .enable_version_rolling(config.version_mask)
        .await
        .map_err(serial)?;
    Ok(chain)
}
