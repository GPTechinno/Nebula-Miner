//! The Nebula miner emulated: the control board (a NUCLEO-H743ZI2 on
//! stm32h7-rax running `nebula-cb`), emberOne/00 hashboards (rp2040-rax
//! running `nebula-hb-emberone`), Forge Axes (rp2350-rax running
//! `nebula-hb-forgeaxe`, `--forgeaxe`), HashHammer (rp2040-rax
//! running `nebula-hb-hashhammer`, `--hashhammer`) and NerdQAxe++ (rp2040-rax
//! running `nebula-hb-nerdqaxe`, `--nerdqaxe`) on a USB hub on its OTG
//! FS port, a network to the host, and a test Stratum V1 pool on the host.
//!
//! In a window by default: the NUCLEO and its LEDs, the hub's boards rendered
//! with their LEDs lit, plugged in and out at will, the pool, the logs;
//! `--headless` prints the logs and a summary instead.
//!
//! `nebula-cb` takes its pool at build time: build it with
//! `POOL_HOST=10.0.2.2 POOL_PORT=<--pool-port>` for the test pool.

mod hub;
mod miner;
mod nucleo;
mod phy;
mod window;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nebula_test_pool as pool;
use nebula_usb_hub::hashboard::HashHammerModel;

use crate::miner::{Miner, PS_PER_MS, SLICE_PS, Source};

pub struct Options {
    rom: String,
    cb: String,
    hb: Option<String>,
    /// emberOne/00s, with `hb`.
    boards: usize,
    /// The Forge Axe's firmware, and how many.
    forgeaxe: Option<String>,
    forgeaxes: usize,
    /// The HashHammer's firmware, and how many.
    hashhammer: Option<String>,
    hashhammers: usize,
    hashhammer_board: HashHammerModel,
    /// The NerdQAxe's firmware, and how many.
    nerdqaxe: Option<String>,
    nerdqaxes: usize,
    direct: bool,
    ms: u64,
    fast: bool,
    easy_bits: Option<u32>,
    budget: u64,
    pool_port: Option<u16>,
    pool_difficulty: f64,
    job_s: u64,
    quiet: bool,
    trace_net: bool,
    headless: bool,
}

fn usage() -> String {
    "usage: nebula-cb-emu [--rom FILE] [--boards N] [--direct] [--ms N] [--fast] [--easy-bits N] \
     [--budget N] [--pool-port P | --no-pool] [--pool-diff D] [--job-s S] [--quiet] [--trace-net] \
     [--headless] [--forgeaxe ELF] [--forgeaxes N] [--hashhammer ELF] [--hashhammers N] [--hashhammer-board 4x70-v2|4x70-v3|8x70-v3] \
     [--nerdqaxe ELF] [--nerdqaxes N] CB_ELF [HB_ELF]"
        .into()
}

fn options() -> Result<Options, String> {
    let mut o = Options {
        rom: concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../upstream/pico-bootrom-rp2040/release/b2.elf"
        )
        .into(),
        cb: String::new(),
        hb: None,
        boards: 2,
        forgeaxe: None,
        forgeaxes: 1,
        hashhammer: None,
        hashhammers: 1,
        hashhammer_board: HashHammerModel::default(),
        nerdqaxe: None,
        nerdqaxes: 1,
        direct: false,
        ms: 60_000,
        fast: false,
        easy_bits: None,
        budget: 200,
        pool_port: Some(3333),
        pool_difficulty: 1e-5,
        job_s: 60,
        quiet: false,
        trace_net: false,
        headless: false,
    };
    let mut elfs = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| -> Result<String, String> {
            args.next().ok_or(format!("{name} needs a value"))
        };
        let number = |s: String| s.parse::<u64>().map_err(|e| e.to_string());
        match a.as_str() {
            "--rom" => o.rom = value("--rom")?,
            "--boards" => o.boards = number(value("--boards")?)? as usize,
            "--forgeaxe" => o.forgeaxe = Some(value("--forgeaxe")?),
            "--forgeaxes" => o.forgeaxes = number(value("--forgeaxes")?)? as usize,
            "--hashhammer" => o.hashhammer = Some(value("--hashhammer")?),
            "--hashhammers" => o.hashhammers = number(value("--hashhammers")?)? as usize,
            "--hashhammer-board" => o.hashhammer_board = value("--hashhammer-board")?.parse()?,
            "--nerdqaxe" => o.nerdqaxe = Some(value("--nerdqaxe")?),
            "--nerdqaxes" => o.nerdqaxes = number(value("--nerdqaxes")?)? as usize,
            "--direct" => o.direct = true,
            "--ms" => o.ms = number(value("--ms")?)?,
            "--fast" => o.fast = true,
            "--easy-bits" => o.easy_bits = Some(number(value("--easy-bits")?)? as u32),
            "--budget" => o.budget = number(value("--budget")?)?,
            "--pool-port" => o.pool_port = Some(number(value("--pool-port")?)? as u16),
            "--no-pool" => o.pool_port = None,
            "--pool-diff" => {
                o.pool_difficulty = value("--pool-diff")?.parse().map_err(|_| "--pool-diff D")?
            }
            "--job-s" => o.job_s = number(value("--job-s")?)?,
            "--quiet" => o.quiet = true,
            "--trace-net" => o.trace_net = true,
            "--headless" => o.headless = true,
            "-h" | "--help" => return Err(usage()),
            path if path.starts_with("--") => return Err(usage()),
            path => elfs.push(path.to_string()),
        }
    }
    let mut elfs = elfs.into_iter();
    o.cb = elfs.next().ok_or_else(usage)?;
    o.hb = elfs.next();
    if elfs.next().is_some() {
        return Err(usage());
    }
    if o.hb.is_none() {
        o.boards = 0;
    }
    if o.forgeaxe.is_none() {
        o.forgeaxes = 0;
    }
    if o.hashhammer.is_none() {
        o.hashhammers = 0;
    }
    if o.nerdqaxe.is_none() {
        o.nerdqaxes = 0;
    }
    if o.direct {
        // the first board alone
        o.nerdqaxes = o
            .nerdqaxes
            .min(usize::from(o.boards + o.forgeaxes + o.hashhammers == 0));
        o.hashhammers = o.hashhammers.min(usize::from(o.boards + o.forgeaxes == 0));
        o.forgeaxes = o.forgeaxes.min(usize::from(o.boards == 0));
        o.boards = o.boards.min(1);
    }
    if o.boards + o.forgeaxes + o.hashhammers + o.nerdqaxes > 7 {
        return Err("seven hashboards at most, the hub's ports".into());
    }
    Ok(o)
}

/// Starts the test pool of `o`, if any.
fn pool(o: &Options) -> Result<Option<Arc<Mutex<pool::Stats>>>, String> {
    let Some(port) = o.pool_port else {
        return Ok(None);
    };
    let stats = pool::start(port, o.pool_difficulty, Duration::from_secs(o.job_s))
        .map_err(|e| format!("pool on port {port}: {e}"))?;
    println!(
        "pool on 127.0.0.1:{port} (10.0.2.2:{port} from the board), difficulty {}",
        o.pool_difficulty
    );
    Ok(Some(stats))
}

fn main() -> Result<(), String> {
    let o = options()?;
    let pool = pool(&o)?;
    if !o.headless {
        window::run(o, pool);
        return Ok(());
    }
    let mut miner = Miner::new(&o, pool.clone())?;
    let started = Instant::now();
    let mut lines = Vec::new();
    let slices = o.ms * PS_PER_MS / SLICE_PS;
    for slice in 0..slices {
        miner.step(&mut lines)?;
        for line in lines.drain(..) {
            if !(o.quiet && matches!(line.source, Source::Hb(_))) {
                println!("{}", line.text);
            }
        }
        if slice > 0 && (slice * SLICE_PS).is_multiple_of(10_000 * PS_PER_MS) {
            println!(
                "--- {} s virtual in {:.1} s",
                slice * SLICE_PS / (1000 * PS_PER_MS),
                started.elapsed().as_secs_f64()
            );
        }
    }
    let host = started.elapsed().as_secs_f64();
    let machine = &miner.nucleo.machine;
    println!(
        "{:.1} s virtual in {host:.1} s: control board {:.1} MIPS, asleep {:.0} %",
        o.ms as f64 / 1000.0,
        machine.instructions as f64 / host / 1e6,
        100.0 * machine.asleep as f64 / machine.now().max(1) as f64
    );
    for (b, board) in miner.boards.iter().enumerate() {
        let c = board.chain_stats();
        println!(
            "hashboard {b}, {}: {} jobs taken by the chips, {} hashes, {} nonces found",
            board.name(),
            c.jobs,
            c.hashes,
            c.nonces
        );
    }
    if let Some(s) = miner.pool() {
        println!(
            "pool: {} shares accepted, {} rejected, best difficulty {:.3e}",
            s.accepted, s.rejected, s.best
        );
    }
    Ok(())
}
