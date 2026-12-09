//! The chain task: it owns the chips' serial line and reset and their
//! supplies. It takes the board once its regulator answers (its 12 V is
//! in), and lets go of it when it stops answering; it powers the chain up
//! and down on [`Command`]s, sends it the jobs of [`JOBS`], publishes the
//! nonces the chips find, reads their dies' temperatures one chip at a
//! time while they hash, and keeps the supply's readings in the status.

use core::convert::Infallible;

use bm13xx_asic::Asic as _;
use bm13xx_chain::{Chain, Error, Sensor, SensorRead};
use bm13xx_protocol::response::ResponseType;
use bm1370::{BM1370, BoardConfig};
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_rp::gpio::Output;
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};
use embassy_time::{Delay, Duration, Instant, Timer};
use fugit::HertzU64;
use nebula_hicd::{ChainConfig, ChainError, Job, Share, ShareTopic, StartResult};
use postcard_rpc::{header::VarSeq, server::Sender};

use crate::{
    app::AppTx,
    board::{
        ASIC_BAUDRATE, ASIC_CNT, ASIC_FAST_BAUDRATE, DIE_MAX_C, DIE_MIN_C, DIE_PERIOD, FREQ_MHZ,
        RESET_SETTLE, VDD_DISCHARGE, VDD_MV, VDD_SETTLE, VDD_START_MV, VOUT_MAX_MV,
    },
    bus::BusMutex,
    cooling,
    power::Psu,
    status,
    uart::AsicUart,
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

/// How often the responses are read.
const POLL: Duration = Duration::from_millis(5);
/// How often the supply is read, and, while hashing, one die.
const TELEMETRY_PERIOD: Duration = Duration::from_secs(2);

pub struct Hw {
    pub bus: &'static BusMutex,
    pub uart: AsicUart,
    /// The chips' reset, active low.
    pub resetn: Output<'static>,
    pub psu: Psu,
}

/// The board: without 12 V, taken, or refused (revision 7) until its
/// regulator stops answering.
#[derive(Clone, Copy, PartialEq, defmt::Format)]
enum Board {
    Off,
    Linked,
    Refused,
}

/// The chain has no busy line.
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

/// The chips' settings on this board: the strongest clock output drive on
/// the domain's last chip.
fn bm1370() -> BM1370 {
    BM1370::new_with_board(BoardConfig {
        domain_end_clko_strength: 15,
        ..BoardConfig::default()
    })
}

/// Takes a board whose regulator came up, refuses revision 7, and lets go
/// of a board whose regulator went.
async fn supervise(hw: &mut Hw, board: &mut Board) {
    let present = hw.psu.present().await;
    match (*board, present) {
        (Board::Off, true) => {
            defmt::info!("board connected");
            *board = Board::Linked;
            if let Err(e) = hw.psu.init().await {
                defmt::warn!("TPS53647: {}", defmt::Debug2Format(&e));
            }
        }
        (Board::Off | Board::Refused, false) => {
            if let Some(id) = hw.psu.tps546().await {
                if *board == Board::Off {
                    defmt::error!(
                        "a TPS546 ({=[u8]:02x}) in the TPS53647's place: revision 7, left alone",
                        id
                    );
                    *board = Board::Refused;
                }
            } else {
                *board = Board::Off;
            }
        }
        (Board::Linked, true) if !hw.psu.ready() => {
            if let Err(e) = hw.psu.init().await {
                defmt::warn!("TPS53647: {}", defmt::Debug2Format(&e));
            }
        }
        (Board::Linked, false) => {
            defmt::warn!("board supply gone");
            hw.resetn.set_low();
            hw.psu.forget();
            hw.psu.off().await;
            hw.psu.io_off();
            status::clear_dies();
            status::set_vrm(None);
            status::update(|s| {
                s.vin_mv = 0;
                s.vdd_mv = 0;
                s.idd_ma = 0;
            });
            *board = Board::Off;
        }
        _ => {}
    }
}

#[embassy_executor::task]
pub async fn chain_task(mut hw: Hw, sender: Sender<AppTx>) {
    hw.resetn.set_low();
    let mut board = Board::Off;
    let mut next = None;
    loop {
        let command = match next.take() {
            Some(c) => c,
            None => match select(COMMANDS.receive(), Timer::after(TELEMETRY_PERIOD)).await {
                Either::First(c) => c,
                Either::Second(()) => {
                    supervise(&mut hw, &mut board).await;
                    if board == Board::Linked {
                        telemetry(&mut hw.psu).await;
                    }
                    continue;
                }
            },
        };
        // jobs only count while the chain runs
        while JOBS.try_receive().is_ok() {}
        match command {
            Command::Stop => {
                if board == Board::Linked {
                    power_off(&mut hw).await;
                }
                STOPPED.signal(());
            }
            Command::Start(config) => {
                supervise(&mut hw, &mut board).await;
                if board != Board::Linked {
                    defmt::warn!("no board to start: {}", board);
                    STARTED.signal(Err(ChainError::Power));
                    continue;
                }
                if !hw.psu.ready()
                    && let Err(e) = hw.psu.init().await
                {
                    defmt::warn!("TPS53647: {}", defmt::Debug2Format(&e));
                    STARTED.signal(Err(ChainError::Power));
                    continue;
                }
                if status::overheat() {
                    defmt::warn!("too hot to start");
                    STARTED.signal(Err(ChainError::Power));
                    continue;
                }
                let then = run(&mut hw, config, &sender).await;
                power_off(&mut hw).await;
                status::update(|s| s.hashing = false);
                if matches!(then, Some(Command::Stop)) {
                    STOPPED.signal(());
                } else {
                    next = then;
                }
            }
        }
    }
}

/// Reads the supply into the status; whether the regulator answered.
async fn telemetry(psu: &mut Psu) -> bool {
    if !psu.ready() {
        return false;
    }
    match psu.read().await {
        Ok(r) => {
            status::update(|s| {
                s.vin_mv = r.vin_mv;
                s.vdd_mv = r.vout_mv;
                s.idd_ma = r.iout_ma;
            });
            status::set_vrm(r.temp);
            true
        }
        Err(_) => false,
    }
}

/// The chips' reset first, then the core supply, then, once it is down,
/// the I/O supplies.
async fn power_off(hw: &mut Hw) {
    hw.resetn.set_low();
    hw.psu.off().await;
    status::clear_dies();
    Timer::after(VDD_DISCHARGE).await;
    hw.psu.io_off();
}

fn serial<E>(_: Error<E, Infallible, Infallible>) -> ChainError {
    ChainError::Serial
}

/// Die `chip`'s temperature, in hundredths of °C, `None` when out of a die's
/// range.
fn die(chip: usize, celsius: Option<f32>) -> Option<i16> {
    match celsius {
        Some(t) if (DIE_MIN_C..=DIE_MAX_C).contains(&t) => Some((t * 100.0) as i16),
        Some(t) => {
            defmt::warn!("die {=usize}: {=f32} °C, not a reading", chip, t);
            None
        }
        None => None,
    }
}

/// Runs the chain until a command, an error, overheating or the board's
/// supply going; returns the command.
async fn run(hw: &mut Hw, config: ChainConfig, sender: &Sender<AppTx>) -> Option<Command> {
    // the board's own settings unless given
    let vdd_mv = config.vdd_mv.unwrap_or(VDD_MV).min(VOUT_MAX_MV);
    let start_mv = vdd_mv.clamp(VDD_START_MV, VOUT_MAX_MV);
    let freq_mhz = config.freq_mhz.unwrap_or(FREQ_MHZ);
    status::update(|s| {
        s.jobs = 0;
        s.nonces = 0;
        s.rx_dropped = 0;
        s.asic_cnt = 0;
    });
    hw.resetn.set_low();
    // never a core supply without full cooling
    if !cooling::full_speed(hw.bus).await {
        defmt::error!("fan controller unset: no supply");
        STARTED.signal(Err(ChainError::Power));
        return None;
    }
    if let Err(e) = hw.psu.check_vin().await {
        defmt::error!("TPS53647: {}", defmt::Debug2Format(&e));
        STARTED.signal(Err(ChainError::Power));
        return None;
    }
    hw.psu.io_on().await;
    // its phases and limits again, as the I/O supplies come up
    if let Err(e) = hw.psu.init().await {
        defmt::error!("TPS53647: {}", defmt::Debug2Format(&e));
        STARTED.signal(Err(ChainError::Power));
        return None;
    }
    let mut set_mv = match hw.psu.on(start_mv).await {
        Ok(mv) => mv,
        Err(e) => {
            defmt::error!("TPS53647: {}", defmt::Debug2Format(&e));
            STARTED.signal(Err(ChainError::Power));
            return None;
        }
    };
    telemetry(&mut hw.psu).await;
    Timer::after(VDD_SETTLE).await;
    hw.resetn.set_high();
    Timer::after(RESET_SETTLE).await;
    let Hw {
        uart, resetn, psu, ..
    } = hw;
    uart.0.set_baudrate(ASIC_BAUDRATE);
    let mut chain = match start(uart, resetn, &config).await {
        Ok(chain) => chain,
        Err(e) => {
            defmt::error!("chain: {}", e);
            STARTED.signal(Err(e));
            return None;
        }
    };
    // the ramp takes about a minute: watched meanwhile
    let watch = async {
        loop {
            Timer::after(TELEMETRY_PERIOD).await;
            if !telemetry(psu).await {
                defmt::error!("board supply gone during the ramp");
                psu.forget();
                return;
            }
            if status::overheat() {
                defmt::error!("overheat during the ramp");
                return;
            }
        }
    };
    match select3(
        ramp(&mut chain, &config, freq_mhz),
        watch,
        COMMANDS.receive(),
    )
    .await
    {
        Either3::First(Ok(())) => {}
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
    }
    if vdd_mv != set_mv {
        set_mv = match psu.set(vdd_mv).await {
            Ok(mv) => mv,
            Err(e) => {
                defmt::error!("TPS53647: {}", defmt::Debug2Format(&e));
                STARTED.signal(Err(ChainError::Power));
                return None;
            }
        };
    }
    let asic_cnt = chain.asic_cnt;
    defmt::info!(
        "{=usize} chips at {=u16} MHz and {=u16} mV, {=f32} GH/s expected",
        asic_cnt,
        freq_mhz,
        set_mv,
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
    let chip = bm1370();
    let mask = config.version_mask;
    let mut seq = 0u32;
    let mut next_telemetry = Instant::now() + TELEMETRY_PERIOD;
    let mut die_chip = 0;
    let mut die_read: Option<SensorRead> = None;
    let mut next_die_read = Instant::now() + DIE_PERIOD;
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
                    Err(_) => return None,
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
                    seq = seq.wrapping_add(1);
                    let _ = sender
                        .publish::<ShareTopic>(VarSeq::from(seq), &share)
                        .await;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => return None,
            }
        }
        if Instant::now() >= next_telemetry {
            next_telemetry = Instant::now() + TELEMETRY_PERIOD;
            let dropped = chain.rx_dropped_bytes() as u32;
            status::update(|s| s.rx_dropped = dropped);
            if !telemetry(psu).await {
                defmt::error!("board supply gone while hashing");
                psu.forget();
                return None;
            }
            // the regulator still holds the chips' supply
            let vdd = status::get().vdd_mv;
            if vdd * 2 < u32::from(set_mv) {
                defmt::error!("VDD {=u32} mV while hashing, {=u16} mV set", vdd, set_mv);
                return None;
            }
            if status::overheat() {
                return None;
            }
        }
        // one step of the die reading under way between the jobs and the nonces
        if let Some(read) = die_read.as_mut() {
            match chain.sensor_step(read).await {
                Ok(Some(t)) => {
                    let chip = read.asic_index();
                    status::set_die(chip, die(chip, t));
                    die_read = None;
                    next_die_read = Instant::now() + DIE_PERIOD;
                }
                Ok(None) => {}
                Err(_) => return None,
            }
        } else if Instant::now() >= next_die_read {
            die_read = Some(SensorRead::new(die_chip, Sensor::DieTemp));
            die_chip = (die_chip + 1) % asic_cnt.min(ASIC_CNT);
        }
    }
}

type AsicChain<'a> = Chain<BM1370, &'a mut AsicUart, NoBusy, &'a mut Output<'static>, Delay>;

/// Enumerates the chips and sets them up, at the frequency they start at.
async fn start<'a>(
    uart: &'a mut AsicUart,
    resetn: &'a mut Output<'static>,
    config: &ChainConfig,
) -> Result<AsicChain<'a>, ChainError> {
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
    chain.init(config.ticket_difficulty).await.map_err(serial)?;
    // also programs the domain's relays and its last chip's clock output
    chain
        .change_baudrate(ASIC_FAST_BAUDRATE)
        .await
        .map_err(serial)?;
    chain.reset_all_cores().await.map_err(serial)?;
    Ok(chain)
}

/// Ramps the chips to `freq_mhz` and lets them roll the version.
async fn ramp(
    chain: &mut AsicChain<'_>,
    config: &ChainConfig,
    freq_mhz: u16,
) -> Result<(), ChainError> {
    chain
        .set_hash_freq(HertzU64::MHz(u64::from(freq_mhz)))
        .await
        .map_err(serial)?;
    // also with a mask of 0: the jobs then carry the block header
    chain
        .enable_version_rolling(config.version_mask)
        .await
        .map_err(serial)
}
