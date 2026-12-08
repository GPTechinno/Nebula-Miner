//! The Nebula control board on an M5Stack CoreP4X emulated: its ESP32-P4 on
//! esp32p4-rax running `nebula-cb-p4x`, its log out of UART0; the M5IOE1 and
//! the PM1 on its internal I2C bus, the IP101GRI Ethernet PHY and a network
//! to the host, the ST7102 panel on the MIPI DSI link, a test Stratum V1
//! pool on the host.
//!
//! In a window by default: the CoreP4X drawn with its 480 × 480 screen
//! showing what the firmware draws, the control board's state, the test
//! pool, the hashboards, the logs; `--headless` prints the logs and a
//! summary instead, `--screen-png` writing the screen at the end.
//!
//! `nebula-cb-p4x` takes its pool at build time: build it with
//! `POOL_HOST=10.0.2.2 POOL_PORT=<--pool-port>` for the test pool.
//!
//! The board's USB-C host port is not emulated yet: the hashboard options
//! are taken and kept for it.

mod corep4x;
mod display;
mod m5ioe1;
mod miner;
mod phy;
mod window;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nebula_hb_emberone_emu::pace::Pace;
use nebula_test_pool as pool;

use crate::miner::{Miner, PS_PER_MS, SLICE_PS, Source};

pub struct Options {
    rom: String,
    cb: String,
    hb: Option<String>,
    boards: usize,
    direct: bool,
    ms: u64,
    easy_bits: Option<u32>,
    budget: u64,
    pool_port: Option<u16>,
    pool_difficulty: f64,
    job_s: u64,
    quiet: bool,
    trace_net: bool,
    unmodelled: bool,
    realtime: bool,
    headless: bool,
    screen_png: Option<String>,
}

fn usage() -> String {
    "usage: nebula-cb-p4x-emu [--rom FILE] [--ms N] [--realtime] [--unmodelled] [--boards N] \
     [--direct] [--easy-bits N] [--budget N] [--pool-port P | --no-pool] [--pool-diff D] \
     [--job-s S] [--quiet] [--trace-net] [--headless] [--screen-png FILE] CB_ELF [HB_ELF]"
        .into()
}

fn options() -> Result<Options, String> {
    let mut o = Options {
        rom: concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../upstream/qemu-espressif/pc-bios/esp32p4-rom.bin"
        )
        .into(),
        cb: String::new(),
        hb: None,
        boards: 2,
        direct: false,
        ms: 60_000,
        easy_bits: None,
        budget: 200,
        pool_port: Some(3333),
        pool_difficulty: 1e-5,
        job_s: 60,
        quiet: false,
        trace_net: false,
        unmodelled: false,
        realtime: false,
        headless: false,
        screen_png: None,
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
            "--direct" => o.direct = true,
            "--ms" => o.ms = number(value("--ms")?)?,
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
            "--unmodelled" => o.unmodelled = true,
            "--realtime" => o.realtime = true,
            "--headless" => o.headless = true,
            "--screen-png" => o.screen_png = Some(value("--screen-png")?),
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
    if o.direct {
        o.boards = 1;
    }
    if o.boards > 7 {
        return Err("seven hashboards at most, the hub's ports".into());
    }
    if o.screen_png.is_some() && !o.headless {
        return Err("--screen-png goes with --headless".into());
    }
    Ok(o)
}

/// What `o` asks for that the board cannot do yet, as the control board's
/// log lines at 0 ms: the hashboards (the USB-C host port).
pub fn not_yet(o: &Options) -> Vec<String> {
    let mut later = Vec::new();
    if let Some(hb) = &o.hb {
        let place = if o.direct { "on the port" } else { "on a hub" };
        let easy = o
            .easy_bits
            .map(|bits| format!(", {bits} easy bits"))
            .unwrap_or_default();
        later.push(format!(
            "{} hashboards of {hb} ({place}{easy}, {} hashes a slice) wait for the USB-C host port",
            o.boards, o.budget
        ));
    }
    later
        .into_iter()
        .map(|l| format!("{:>10.3} ms  [cb] emu: not emulated yet: {l}", 0.0))
        .collect()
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
    for line in not_yet(&o) {
        println!("{line}");
    }
    let mut miner = Miner::new(&o, pool)?;
    let started = Instant::now();
    let mut pace = Pace::new(miner.now());
    let mut lines = Vec::new();
    let slices = o.ms * PS_PER_MS / SLICE_PS;
    for slice in 0..slices {
        miner.step(&mut lines)?;
        for line in lines.drain(..) {
            if !(o.quiet && matches!(line.source, Source::Hb(_))) {
                println!("{}", line.text);
            }
        }
        if o.realtime {
            std::thread::sleep(pace.ahead(miner.now()));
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
    let board = &miner.board;
    let chip = &board.chip;
    let virt = chip.now() as f64 / (1000 * PS_PER_MS) as f64;
    println!(
        "{virt:.1} s virtual in {host:.2} s ({:.1}x real time): control board {:.1} MIPS, asleep {:.0} %, PC {:#010x}",
        virt / host,
        chip.instructions as f64 / host / 1e6,
        100.0 * chip.asleep as f64 / chip.now().max(1) as f64,
        chip.pc()
    );
    println!(
        "{} interrupts, {} exceptions, {} registers outside the SoC's models accessed{}",
        chip.interrupts,
        chip.exception_count,
        board.unmodelled_registers,
        if o.unmodelled {
            ""
        } else {
            " (--unmodelled lists them)"
        }
    );
    let (frames, underruns, lanes, bit_rate) = board.dsi();
    println!(
        "Display: {}, showing {}; DSI {} frames, {} underruns, {lanes} lanes{}",
        board.display().describe(),
        if board.display().shows {
            "the last frame"
        } else {
            "nothing"
        },
        frames,
        underruns,
        bit_rate
            .map(|r| format!(" at {} Mb/s", r / 1_000_000))
            .unwrap_or_default()
    );
    let traffic = board.traffic();
    println!(
        "Ethernet: link {}, {}, {} frames sent, {} received, {} dropped",
        if board.link.load(std::sync::atomic::Ordering::Relaxed) {
            "up"
        } else {
            "down"
        },
        board
            .ip
            .map(|ip| format!("{ip} leased"))
            .unwrap_or_else(|| "no lease".into()),
        traffic.sent,
        traffic.received,
        traffic.dropped
    );
    for (b, board) in miner.boards.iter().enumerate() {
        let c = &board.chain;
        println!(
            "hashboard {b}: {} jobs taken by the chips, {} hashes, {} nonces found",
            c.jobs_received, c.hashes, c.nonces_found
        );
    }
    if let Some(s) = miner.pool() {
        println!(
            "pool: {}, {} jobs sent, {} shares accepted, {} rejected, best difficulty {:.3e}",
            match (&s.client, &s.worker) {
                (Some(_), Some(w)) => format!("{w} authorized"),
                (Some(c), None) => format!("{c} connected"),
                _ => "no client".into(),
            },
            s.jobs,
            s.accepted,
            s.rejected,
            s.best
        );
    }
    if let Some(path) = &o.screen_png {
        let screen = miner.board.screen();
        display::write_png(path, screen)?;
        println!("the screen written to {path}");
    }
    Ok(())
}
