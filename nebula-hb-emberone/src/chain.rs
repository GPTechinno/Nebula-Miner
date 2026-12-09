//! The chain task: it owns the chips' serial line and reset, the board's
//! power and I2C bus, and the LED. It powers the chain up and down on
//! [`Command`]s, sends it the jobs of [`JOBS`], publishes the nonces the
//! chips find, and keeps the [`Status`] up to date.

use core::{cell::Cell, convert::Infallible};

use bm13xx_asic::Asic as _;
use bm13xx_chain::{Chain, Error};
use bm13xx_protocol::response::ResponseType;
use bm1362::BM1362;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_rp::{
    gpio::Output,
    i2c::{Async, I2c},
    peripherals::{I2C1, PIO0},
    pio_programs::ws2812::{Grb, PioWs2812},
};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Delay, Duration, Instant, Timer};
use fugit::HertzU64;
use nebula_hicd::{ChainConfig, ChainError, Job, Share, ShareTopic, StartResult, Status};
use postcard_rpc::{header::VarSeq, server::Sender};
use smart_leds::RGB8;

use crate::{
    app::AppTx,
    board::{ASIC_BAUDRATE, ASIC_CNT, FREQ_MHZ, MAX_TEMP, VDD_MV},
    power::{self, Tps546},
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

const IDLE: Status = Status {
    hashing: false,
    asic_cnt: 0,
    freq_mhz: 0,
    vin_mv: 0,
    vdd_mv: 0,
    idd_ma: 0,
    temp_left: None,
    temp_right: None,
    temp_asic: None,
    jobs: 0,
    nonces: 0,
    rx_dropped: 0,
};
static STATUS: Mutex<CriticalSectionRawMutex, Cell<Status>> = Mutex::new(Cell::new(IDLE));

pub fn status() -> Status {
    STATUS.lock(Cell::get)
}

fn update(f: impl FnOnce(&mut Status)) {
    STATUS.lock(|c| {
        let mut s = c.get();
        f(&mut s);
        c.set(s);
    });
}

/// How often the responses are read.
const POLL: Duration = Duration::from_millis(5);
const TELEMETRY_PERIOD: Duration = Duration::from_secs(2);
/// VDDIO's settling time before the core supply comes up.
const VDDIO_SETTLE: Duration = Duration::from_millis(5);
/// How long the core supply has to reach its voltage.
const VDD_TIMEOUT: Duration = Duration::from_secs(2);

const LED_IDLE: RGB8 = RGB8 { r: 0, g: 0, b: 8 };
const LED_STARTING: RGB8 = RGB8 { r: 16, g: 12, b: 0 };
const LED_HASHING: RGB8 = RGB8 { r: 0, g: 16, b: 0 };
const LED_ERROR: RGB8 = RGB8 { r: 16, g: 0, b: 0 };

pub type Led = PioWs2812<'static, PIO0, 0, 1, Grb>;
pub type BoardI2c = I2c<'static, I2C1, Async>;

pub struct Hw {
    pub uart: AsicUart,
    /// The chips' reset, active low.
    pub resetn: Output<'static>,
    /// The TPS546's enable.
    pub pwr_en: Output<'static>,
    /// The chips' I/O supply.
    pub io_pwr_en: Output<'static>,
    pub i2c: BoardI2c,
    pub led: Led,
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

#[embassy_executor::task]
pub async fn chain_task(mut hw: Hw, sender: Sender<AppTx>) {
    let mut tps = Tps546::probe(&mut hw.i2c).await.ok();
    if tps.is_none() {
        defmt::warn!("no TPS546");
    }
    hw.led.write(&[LED_IDLE]).await;
    let mut next = None;
    loop {
        let command = match next.take() {
            Some(c) => c,
            None => match select(COMMANDS.receive(), Timer::after(TELEMETRY_PERIOD)).await {
                Either::First(c) => c,
                Either::Second(()) => {
                    telemetry(&mut hw.i2c, tps.as_ref()).await;
                    continue;
                }
            },
        };
        // jobs only count while the chain runs
        while JOBS.try_receive().is_ok() {}
        match command {
            Command::Stop => {
                power_off(&mut hw, tps.as_ref()).await;
                hw.led.write(&[LED_IDLE]).await;
                STOPPED.signal(());
            }
            Command::Start(config) => {
                if tps.is_none() {
                    tps = Tps546::probe(&mut hw.i2c).await.ok();
                }
                let Some(regulator) = tps.as_ref() else {
                    STARTED.signal(Err(ChainError::Power));
                    continue;
                };
                hw.led.write(&[LED_STARTING]).await;
                let (then, ok) = run(&mut hw, regulator, config, &sender).await;
                power_off(&mut hw, tps.as_ref()).await;
                update(|s| s.hashing = false);
                hw.led.write(&[if ok { LED_IDLE } else { LED_ERROR }]).await;
                if matches!(then, Some(Command::Stop)) {
                    STOPPED.signal(());
                } else {
                    next = then;
                }
            }
        }
    }
}

/// Reads the sensors into the status; false above the temperature limit.
async fn telemetry(i2c: &mut BoardI2c, tps: Option<&Tps546>) -> bool {
    let left = power::tmp1075(i2c).await.ok();
    let (right, asic) = match power::tmp451(i2c).await {
        Ok((local, remote)) => (Some(local), remote),
        Err(_) => (None, None),
    };
    let reading = match tps {
        Some(t) => t.read(i2c).await.ok(),
        None => None,
    };
    update(|s| {
        s.temp_left = left;
        s.temp_right = right;
        s.temp_asic = asic;
        if let Some(r) = reading {
            s.vin_mv = r.vin_mv;
            s.vdd_mv = r.vout_mv;
            s.idd_ma = r.iout_ma;
        }
    });
    let hottest = [left, right, asic].into_iter().flatten().max();
    match hottest {
        Some(t) if t >= MAX_TEMP => {
            defmt::error!("{=i16} c°C: too hot", t);
            false
        }
        _ => true,
    }
}

async fn power_off(hw: &mut Hw, tps: Option<&Tps546>) {
    hw.resetn.set_low();
    if let Some(t) = tps {
        let _ = t.off(&mut hw.i2c).await;
    }
    hw.pwr_en.set_low();
    hw.io_pwr_en.set_low();
}

/// The supplies up, in order.
async fn power_on(hw: &mut Hw, tps: &Tps546, vdd_mv: u16) -> Result<(), ChainError> {
    hw.resetn.set_low();
    hw.io_pwr_en.set_high();
    Timer::after(VDDIO_SETTLE).await;
    hw.pwr_en.set_high();
    tps.on(&mut hw.i2c, vdd_mv)
        .await
        .map_err(|_| ChainError::Power)?;
    let deadline = Instant::now() + VDD_TIMEOUT;
    loop {
        Timer::after_millis(20).await;
        let r = tps.read(&mut hw.i2c).await.map_err(|_| ChainError::Power)?;
        // within 5 %
        if r.on && r.vout_mv.abs_diff(u32::from(vdd_mv)) * 20 <= u32::from(vdd_mv) {
            defmt::info!("VDD {=u32} mV, VIN {=u32} mV", r.vout_mv, r.vin_mv);
            return Ok(());
        }
        if Instant::now() >= deadline {
            defmt::error!("VDD {=u32} mV, {=u16} mV asked", r.vout_mv, vdd_mv);
            return Err(ChainError::Power);
        }
    }
}

fn serial<E>(_: Error<E, Infallible, Infallible>) -> ChainError {
    ChainError::Serial
}

/// Runs the chain until a command, an error or overheating; returns the
/// command, and false after an error.
async fn run(
    hw: &mut Hw,
    tps: &Tps546,
    config: ChainConfig,
    sender: &Sender<AppTx>,
) -> (Option<Command>, bool) {
    // the board's own settings unless given
    let vdd_mv = config.vdd_mv.unwrap_or(VDD_MV);
    let freq_mhz = config.freq_mhz.unwrap_or(FREQ_MHZ);
    update(|s| {
        s.jobs = 0;
        s.nonces = 0;
        s.rx_dropped = 0;
        s.asic_cnt = 0;
    });
    if let Err(e) = power_on(hw, tps, vdd_mv).await {
        STARTED.signal(Err(e));
        return (None, false);
    }
    let Hw {
        uart,
        resetn,
        i2c,
        led,
        ..
    } = hw;
    uart.0.set_baudrate(ASIC_BAUDRATE);
    let mut chain = match start(uart, resetn, &config, freq_mhz).await {
        Ok(chain) => chain,
        Err(e) => {
            defmt::error!("chain: {}", e);
            STARTED.signal(Err(e));
            return (None, false);
        }
    };
    let asic_cnt = chain.asic_cnt;
    defmt::info!(
        "{=usize} chips at {=u16} MHz, {=f32} GH/s expected",
        asic_cnt,
        freq_mhz,
        chain.theoretical_hashrate_ghs()
    );
    update(|s| {
        s.hashing = true;
        s.asic_cnt = asic_cnt as u8;
        s.freq_mhz = freq_mhz;
    });
    telemetry(i2c, Some(tps)).await;
    STARTED.signal(Ok(asic_cnt as u8));
    led.write(&[LED_HASHING]).await;

    // the job sent under each chain job id: its id and version
    let mut book = [None::<(u32, u32)>; 32];
    let chip = BM1362::default();
    let mask = config.version_mask;
    let mut seq = 0u32;
    let mut next_telemetry = Instant::now() + TELEMETRY_PERIOD;
    loop {
        match select3(COMMANDS.receive(), JOBS.receive(), Timer::after(POLL)).await {
            Either3::First(c) => return (Some(c), true),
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
                        update(|s| s.jobs = s.jobs.wrapping_add(1));
                    }
                    Err(_) => return (None, false),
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
                    update(|s| s.nonces = s.nonces.wrapping_add(1));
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
        if Instant::now() >= next_telemetry {
            next_telemetry += TELEMETRY_PERIOD;
            let dropped = chain.rx_dropped_bytes() as u32;
            update(|s| s.rx_dropped = dropped);
            if !telemetry(i2c, Some(tps)).await {
                return (None, false);
            }
        }
    }
}

type AsicChain<'a> = Chain<BM1362, &'a mut AsicUart, NoBusy, &'a mut Output<'static>, Delay>;

/// Enumerates the chips and sets them up.
async fn start<'a>(
    uart: &'a mut AsicUart,
    resetn: &'a mut Output<'static>,
    config: &ChainConfig,
    freq_mhz: u16,
) -> Result<AsicChain<'a>, ChainError> {
    let mut chain = Chain::enumerate(BM1362::default(), uart, NoBusy, resetn, Delay)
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
    chain.reset_all_cores().await.map_err(serial)?;
    chain
        .set_hash_freq(HertzU64::MHz(u64::from(freq_mhz)))
        .await
        .map_err(serial)?;
    // also with a mask of 0: the jobs then carry the block header
    chain
        .enable_version_rolling(config.version_mask)
        .await
        .map_err(serial)?;
    Ok(chain)
}
