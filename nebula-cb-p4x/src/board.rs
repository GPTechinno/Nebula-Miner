//! A hashboard on the USB: its bulk pipes carry postcard-rpc frames, a
//! [`Session`] drives it. It takes the pool's jobs, and its nonces that meet
//! the pool's difficulty go to the pool.

use core::sync::atomic::Ordering;

use defmt::{info, warn};
use embassy_futures::select::{Either, select, select4};
use embassy_sync::{
    blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Instant, Timer};
use embassy_usb_driver::host::{PipeError, UsbHostAllocator, UsbPipe, pipe};
use heapless::Vec;
use nebula_hicd::{ChainError, DiagState, Job};
use nebula_host::{
    link::MAX_FRAME,
    session::{Event, Session},
    share,
};

use crate::{
    config::{JOB_INTERVAL_MS, MAX_BOARDS, chain_config},
    status::{self, BoardState, ChainFault},
    usb::{self, Alloc},
    work::{BOARDS_HASHING, JOBS, MiningJob, PoolShare, SHARES, epoch, mask},
};

pub type InPipe = <Alloc as UsbHostAllocator<'static>>::Pipe<pipe::Bulk, pipe::In>;
pub type OutPipe = <Alloc as UsbHostAllocator<'static>>::Pipe<pipe::Bulk, pipe::Out>;
type Frame = Vec<u8, MAX_FRAME>;

/// A board's device went away: its task ends.
pub static GONE: [Signal<CriticalSectionRawMutex, ()>; MAX_BOARDS] =
    [const { Signal::new() }; MAX_BOARDS];

/// How often the session looks at the time, ms.
const TICK_MS: u64 = 50;
/// Transfer errors in a row before the board counts as gone.
const MAX_ERRORS: u32 = 10;
/// Jobs kept for the shares that come late.
const BOOK: usize = 8;

#[embassy_executor::task(pool_size = MAX_BOARDS)]
pub async fn board_task(slot: usize, mut rx: InPipe, mut tx: OutPipe) {
    let incoming = Channel::<NoopRawMutex, Frame, 4>::new();
    let outgoing = Channel::<NoopRawMutex, Frame, 4>::new();
    // the IN transfers are never dropped half way: a frame acknowledged to
    // the board would be lost
    let reader = async {
        let mut buf = [0u8; MAX_FRAME];
        let mut errors = 0;
        loop {
            match rx.request_in(&mut buf).await {
                Ok(n) => {
                    errors = 0;
                    if let Ok(frame) = Frame::from_slice(&buf[..n]) {
                        incoming.send(frame).await;
                    }
                }
                Err(PipeError::Disconnected) => return,
                Err(e) => {
                    errors += 1;
                    warn!("board {}: IN {}", slot, e);
                    if errors >= MAX_ERRORS {
                        return;
                    }
                    Timer::after_millis(10).await;
                }
            }
        }
    };
    let writer = async {
        let mut errors = 0;
        loop {
            let frame = outgoing.receive().await;
            match tx.request_out(&frame, true).await {
                Ok(()) => errors = 0,
                Err(PipeError::Disconnected) => return,
                Err(e) => {
                    errors += 1;
                    warn!("board {}: OUT {}", slot, e);
                    if errors >= MAX_ERRORS {
                        return;
                    }
                }
            }
        }
    };
    select4(
        reader,
        writer,
        run(slot, &incoming, &outgoing),
        GONE[slot].wait(),
    )
    .await;
    info!("board {}: gone", slot);
    status::board_gone(slot);
    usb::release(slot);
}

/// A job sent to the board, kept for its shares.
struct Sent {
    job: Job,
    work: MiningJob,
}

/// The board's statistics.
#[derive(Default)]
struct Stats {
    nonces: u32,
    /// Nonces below the ticket difficulty.
    errors: u32,
    shares: u32,
    best: f64,
    since: Option<Instant>,
}

async fn run(
    slot: usize,
    incoming: &Channel<NoopRawMutex, Frame, 4>,
    outgoing: &Channel<NoopRawMutex, Frame, 4>,
) -> ! {
    let mut chain_mask = mask();
    let mut config = chain_config(chain_mask);
    let mut session = Session::new(config);
    let mut book: [Option<Sent>; BOOK] = [const { None }; BOOK];
    let mut next_id = 0u32;
    let mut next_job_ms: Option<u64> = None;
    let mut epoch_seen = epoch();
    let mut hashing = false;
    let mut stats = Stats::default();
    let mut buf = [0u8; MAX_FRAME];
    status::board(slot, |_| {});
    loop {
        if let Either::First(frame) = select(incoming.receive(), Timer::after_millis(TICK_MS)).await
        {
            session.handle(&frame, Instant::now().as_millis());
        }
        let now = Instant::now().as_millis();
        while let Ok(frame) = incoming.try_receive() {
            session.handle(&frame, now);
        }
        while let Some(event) = session.next_event() {
            match event {
                Event::Info(i) => {
                    info!(
                        "board {}: {} {} x {}, firmware {}",
                        slot,
                        i.board.as_str(),
                        i.asic_cnt,
                        i.asic.as_str(),
                        i.version.as_str()
                    );
                    status::board(slot, |b| {
                        b.name = i.board.clone();
                        b.asic = i.asic.clone();
                        b.chips = i.asic_cnt;
                        b.firmware = i.version.clone();
                        if b.state == BoardState::Attached {
                            b.state = BoardState::Starting;
                        }
                    });
                }
                Event::Started(n) => {
                    info!("board {}: chain started, {} chips", slot, n);
                    status::board(slot, |b| {
                        b.state = BoardState::Hashing;
                        b.chips = n;
                        b.ghs = 0.0;
                    });
                    next_job_ms = Some(now);
                    stats = Stats {
                        since: Some(Instant::now()),
                        ..Stats::default()
                    };
                }
                Event::StartFailed(e) => {
                    warn!("board {}: chain did not start: {}", slot, e);
                    let fault = match e {
                        ChainError::Power => ChainFault::Power,
                        ChainError::NoChip => ChainFault::NoChip,
                        ChainError::MissingChips { found } => ChainFault::MissingChips(found),
                        ChainError::Serial => ChainFault::Serial,
                    };
                    status::board(slot, |b| b.state = BoardState::Failed(fault));
                }
                Event::Share(s) => {
                    stats.nonces += 1;
                    let Some(sent) = book[s.job_id as usize % BOOK]
                        .as_ref()
                        .filter(|sent| sent.job.id == s.job_id)
                    else {
                        continue;
                    };
                    let d = share::share_difficulty(&sent.job, s.version, s.nonce);
                    stats.best = stats.best.max(d);
                    status::nonce_found(d);
                    // below the ticket: a chip's error (it can still be a share
                    // when the pool's difficulty is lower still)
                    if d < f64::from(config.ticket_difficulty) {
                        stats.errors += 1;
                    }
                    if d >= sent.work.difficulty {
                        stats.shares += 1;
                        let w = &sent.work;
                        let _ = SHARES.try_send(PoolShare {
                            job_id: w.job_id.clone(),
                            extranonce2: w.extranonce2.clone(),
                            ntime: w.ntime,
                            nonce: s.nonce,
                            version_bits: s.version & config.version_mask,
                        });
                    }
                }
                Event::Status(s) => {
                    // the hashrate from the nonces at the ticket difficulty
                    let secs = stats.since.map_or(0, |t| t.elapsed().as_secs()).max(1);
                    let ghs =
                        stats.nonces as f32 * config.ticket_difficulty as f32 * 4.295 / secs as f32;
                    info!(
                        "board {}: {} GH/s, {} nonces ({} errors), {} shares, best {}, VIN {} mV, VDD {} mV {} mA, {} mW, {} {} {} c°C",
                        slot,
                        ghs,
                        stats.nonces,
                        stats.errors,
                        stats.shares,
                        stats.best,
                        s.vin_mv,
                        s.vdd_mv,
                        s.idd_ma,
                        s.power_mw,
                        s.temp_left,
                        s.temp_right,
                        s.temp_asic
                    );
                    status::board(slot, |b| {
                        if s.hashing {
                            b.state = BoardState::Hashing;
                            b.ghs = ghs;
                        } else if b.state == BoardState::Silent {
                            b.state = BoardState::Starting;
                        }
                        b.temp_c = s
                            .temp_asic
                            .or(s.temp_left)
                            .or(s.temp_right)
                            .map(|t| f32::from(t) / 100.0);
                        b.vin = (s.vin_mv > 0).then(|| s.vin_mv as f32 / 1000.0);
                    });
                }
                Event::Stopped => {
                    warn!("board {}: chain stopped", slot);
                    status::board(slot, |b| {
                        b.state = BoardState::Stopped;
                        b.ghs = 0.0;
                    });
                }
                Event::Timeout => {
                    warn!("board {}: no answer", slot);
                    status::board(slot, |b| b.state = BoardState::Silent);
                }
                Event::Diag(d) => {
                    info!(
                        "board {}: diagnosis {} {}, {} points",
                        slot, d.run, d.state, d.points
                    );
                    if d.state == DiagState::Running {
                        status::board(slot, |b| b.state = BoardState::Diagnosing);
                    }
                }
                Event::DiagRefused(e) => warn!("board {}: no diagnosis: {}", slot, e),
                Event::Points(n) => {
                    info!("board {}: {} points known", slot, n);
                    status::board(slot, |b| {
                        if b.state == BoardState::Diagnosing {
                            b.state = BoardState::Starting;
                        }
                    });
                }
                Event::Power(p) => info!("board {}: power taken, expecting {}", slot, p),
                Event::PowerRefused(e) => warn!("board {}: power refused: {}", slot, e),
                Event::Log(line) => info!("board {}: {}", slot, line.as_str()),
            }
        }
        if session.running() != hashing {
            hashing = session.running();
            if hashing {
                BOARDS_HASHING.fetch_add(1, Ordering::Relaxed);
            } else {
                BOARDS_HASHING.fetch_sub(1, Ordering::Relaxed);
            }
        }
        // the pool granted other version bits: the chain starts again with them
        if mask() != chain_mask {
            chain_mask = mask();
            config = chain_config(chain_mask);
            session.restart(config);
        }
        if session.running() {
            let clean = epoch() != epoch_seen;
            if clean || next_job_ms.is_some_and(|t| now >= t) {
                // jobs rolled before the pool's last clean are stale
                while let Ok(work) = JOBS.try_receive() {
                    if work.epoch != epoch() {
                        continue;
                    }
                    let job = Job {
                        id: next_id,
                        version: work.version,
                        prev_hash: work.prev_hash,
                        merkle_root: work.merkle_root,
                        ntime: work.ntime,
                        nbits: work.nbits,
                        clean,
                    };
                    session.send_job(job);
                    book[next_id as usize % BOOK] = Some(Sent { job, work });
                    next_id = next_id.wrapping_add(1);
                    next_job_ms = Some(now + JOB_INTERVAL_MS);
                    epoch_seen = epoch();
                    break;
                }
            }
        }
        while let Some(len) = session.poll_transmit(now, &mut buf) {
            if let Ok(frame) = Frame::from_slice(&buf[..len]) {
                outgoing.send(frame).await;
            }
        }
    }
}
