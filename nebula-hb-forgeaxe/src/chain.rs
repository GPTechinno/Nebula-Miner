//! The chain task: it owns the chips' serial line and reset, their supply
//! and the status lights. It powers the chain up and down on [`Command`]s,
//! sends it the jobs of [`JOBS`], publishes the nonces the chips find, and
//! keeps the supply's readings in the status.

use core::convert::Infallible;

use bm13xx_asic::{Asic as _, register::ChipIdentification};
use bm13xx_chain::{Chain, Error};
use bm13xx_protocol::{
    command::{Command as Cmd, Destination},
    response::ResponseType,
};
use bm1370::{BM1370, BoardConfig};
use embassy_futures::select::{Either, Either3, select, select3};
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
use nebula_hicd::{ChainConfig, ChainError, Job, Share, ShareTopic, StartResult};
use postcard_rpc::{header::VarSeq, server::Sender};
use smart_leds::RGB8;

use crate::{
    app::AppTx,
    board::{
        ASIC_BAUDRATE, ASIC_CNT, ASIC_FAST_BAUDRATE, DIE_SENSOR_TIMEOUT, FREQ_MHZ, RESET_ATTEMPTS,
        RESET_HOLD, RESET_PULSE, VDD_MV,
    },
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
const TELEMETRY_PERIOD: Duration = Duration::from_secs(2);

/// The ring's LEDs.
pub const RING_LEDS: usize = 16;
const RING_IDLE: RGB8 = RGB8 { r: 0, g: 0, b: 8 };
const RING_STARTING: RGB8 = RGB8 { r: 16, g: 12, b: 0 };
const RING_HASHING: RGB8 = RGB8 { r: 0, g: 16, b: 0 };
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
    pub lights: Lights,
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

/// The chips' settings on this board: the die diodes routed to the TMP464,
/// the strongest clock output drive on the domain's last chip.
fn bm1370() -> BM1370 {
    BM1370::new_with_board(BoardConfig {
        diode_vdd_mux_sel: Some(2),
        domain_end_clko_strength: 15,
        ..BoardConfig::default()
    })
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
        match command {
            Command::Stop => {
                power_off(&mut hw).await;
                hw.lights.show(RING_IDLE).await;
                STOPPED.signal(());
            }
            Command::Start(config) => {
                if !hw.psu.ready()
                    && let Err(e) = hw.psu.init().await
                {
                    defmt::warn!("TPS53647: {}", defmt::Debug2Format(&e));
                    STARTED.signal(Err(ChainError::Power));
                    continue;
                }
                if status::overheat() || status::fan_stopped() {
                    defmt::warn!("too hot to start");
                    STARTED.signal(Err(ChainError::Power));
                    continue;
                }
                hw.lights.show(RING_STARTING).await;
                let (then, ok) = run(&mut hw, config, &sender).await;
                power_off(&mut hw).await;
                status::update(|s| s.hashing = false);
                hw.lights
                    .show(if ok { RING_IDLE } else { RING_ERROR })
                    .await;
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
async fn telemetry(psu: &mut Psu) {
    status::chain_seen();
    if !psu.ready() {
        return;
    }
    if let Ok(r) = psu.read().await {
        status::update(|s| {
            s.vin_mv = r.vin_mv;
            s.vdd_mv = r.vout_mv;
            s.idd_ma = r.iout_ma;
        });
    }
}

/// Whether the chips must go off: overheating, no temperature from them, or
/// no fan.
fn unsafe_dies() -> bool {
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

fn serial<E>(_: Error<E, Infallible, Infallible>) -> ChainError {
    ChainError::Serial
}

/// Runs the chain until a command, an error or overheating; returns the
/// command, and false after an error.
async fn run(hw: &mut Hw, config: ChainConfig, sender: &Sender<AppTx>) -> (Option<Command>, bool) {
    // the board's own settings unless given
    let vdd_mv = config.vdd_mv.unwrap_or(VDD_MV);
    let freq_mhz = config.freq_mhz.unwrap_or(FREQ_MHZ);
    status::update(|s| {
        s.jobs = 0;
        s.nonces = 0;
        s.rx_dropped = 0;
        s.asic_cnt = 0;
    });
    hw.resetn.set_low();
    if let Err(e) = hw.psu.on(vdd_mv).await {
        defmt::error!("TPS53647: {}", defmt::Debug2Format(&e));
        STARTED.signal(Err(ChainError::Power));
        return (None, false);
    }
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
        STARTED.signal(Err(ChainError::Power));
        return (None, false);
    }
    let Hw {
        uart,
        resetn,
        psu,
        lights,
    } = hw;
    uart.0.set_baudrate(ASIC_BAUDRATE);
    // the frequency ramp takes about a minute: watched meanwhile
    let watch = async {
        loop {
            Timer::after(TELEMETRY_PERIOD).await;
            telemetry(psu).await;
            if unsafe_dies() {
                return;
            }
        }
    };
    let mut chain = match select(start(uart, resetn, &config, freq_mhz), watch).await {
        Either::First(Ok(chain)) => chain,
        Either::First(Err(e)) => {
            defmt::error!("chain: {}", e);
            STARTED.signal(Err(e));
            return (None, false);
        }
        Either::Second(()) => {
            STARTED.signal(Err(ChainError::Power));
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
    status::update(|s| {
        s.hashing = true;
        s.asic_cnt = asic_cnt as u8;
        s.freq_mhz = freq_mhz;
    });
    telemetry(psu).await;
    STARTED.signal(Ok(asic_cnt as u8));
    lights.show(RING_HASHING).await;

    // the job sent under each chain job id: its id and version
    let mut book = [None::<(u32, u32)>; 32];
    let chip = bm1370();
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
                        status::update(|s| s.jobs = s.jobs.wrapping_add(1));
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
        if Instant::now() >= next_telemetry {
            next_telemetry += TELEMETRY_PERIOD;
            let dropped = chain.rx_dropped_bytes() as u32;
            status::update(|s| s.rx_dropped = dropped);
            telemetry(psu).await;
            if unsafe_dies() {
                return (None, false);
            }
        }
    }
}

type AsicChain<'a> = Chain<BM1370, &'a mut AsicUart, NoBusy, &'a mut Output<'static>, Delay>;

/// Whether a chip answers a read of the identification.
async fn answers(uart: &mut AsicUart) -> bool {
    let mut buf = [0u8; 64];
    // what the reset left on the line
    while let Ok(Ok(_)) = with_timeout(Duration::from_millis(5), uart.read(&mut buf)).await {}
    let cmd = Cmd::read_reg(ChipIdentification::ADDR, Destination::All);
    if uart.write_all(&cmd).await.is_err() {
        return false;
    }
    let mut any = false;
    // the answers are left to the chain's own enumeration, which asks again
    while let Ok(Ok(_)) = with_timeout(Duration::from_millis(200), uart.read(&mut buf)).await {
        any = true;
    }
    any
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

/// Enumerates the chips and sets them up.
async fn start<'a>(
    uart: &'a mut AsicUart,
    resetn: &'a mut Output<'static>,
    config: &ChainConfig,
    freq_mhz: u16,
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
    chain.init(config.ticket_difficulty).await.map_err(serial)?;
    // also programs the domain's relays and its last chip's clock output
    chain
        .change_baudrate(ASIC_FAST_BAUDRATE)
        .await
        .map_err(serial)?;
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
