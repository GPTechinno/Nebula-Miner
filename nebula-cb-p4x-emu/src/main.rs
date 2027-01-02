//! The Nebula control board on an M5Stack CoreP4X emulated: its ESP32-P4 on
//! esp32p4-rax running `nebula-cb-p4x`, its log out of UART0; the M5IOE1 and
//! the PM1 on its internal I2C bus, the IP101GRI Ethernet PHY and a network
//! to the host, the ST7102 panel on the MIPI DSI link, emberOne/00
//! hashboards (rp2040-rax running `nebula-hb-emberone`), Forge Axes
//! (rp2350-rax running `nebula-hb-forgeaxe`, `--forgeaxe`), HashHammer
//! (rp2040-rax running `nebula-hb-hashhammer`, `--hashhammer`) and
//! NerdQAxe++ (rp2040-rax running `nebula-hb-nerdqaxe`, `--nerdqaxe`) on a
//! USB hub on its USB-C host port, a test Stratum V1 pool on the host.
//!
//! In a window by default: the CoreP4X drawn with its 480 × 480 screen
//! showing what the firmware draws, the control board's state, the test
//! pool, the hashboards plugged in and out at will, the logs; `--headless`
//! prints the logs and a summary instead, `--screen-png` writing the screen
//! at the end.
//!
//! `nebula-cb-p4x` takes its pool at build time: build it with
//! `POOL_HOST=10.0.2.2 POOL_PORT=<--pool-port>` for the test pool.

mod corep4x;
mod display;
mod m5ioe1;
mod miner;
mod phy;
mod usb;
mod window;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nebula_emu_common::pace::Pace;
use nebula_test_pool as pool;
use nebula_usb_hub::hashboard::HashHammerModel;

use crate::miner::{Line, Miner, PS_PER_MS, SLICE_PS, Source};

/// The hashboards the firmware drives at once: the full-speed OTG's 8 host
/// channels, two for the hub and two for each board.
const MAX_BOARDS: usize = 3;

pub struct Options {
    rom: String,
    cb: String,
    hb: Option<String>,
    hb_rom: String,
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
    unmodelled: bool,
    realtime: bool,
    headless: bool,
    screen_png: Option<String>,
    /// Hashboards plugged in or out during a headless run: the time (ms),
    /// the board, plugged in.
    plug_events: Vec<(u64, usize, bool)>,
}

fn usage() -> String {
    "usage: nebula-cb-p4x-emu [--rom FILE] [--hb-rom FILE] [--ms N] [--realtime] [--unmodelled] \
     [--boards N] [--direct] [--fast] [--easy-bits N] [--budget N] [--pool-port P | --no-pool] \
     [--pool-diff D] [--job-s S] [--quiet] [--trace-net] [--headless] [--screen-png FILE] \
     [--unplug B@MS] [--plug B@MS] [--forgeaxe ELF] [--forgeaxes N] [--hashhammer ELF] \
     [--hashhammers N] [--hashhammer-board 4x70-v2|4x70-v3|8x70-v3] [--nerdqaxe ELF] [--nerdqaxes N] CB_ELF [HB_ELF]"
        .into()
}

/// `B@MS`: a board and a time.
fn board_at(s: &str) -> Result<(u64, usize), String> {
    let (b, ms) = s.split_once('@').ok_or_else(usage)?;
    let b = b.parse().map_err(|_| usage())?;
    let ms = ms.parse().map_err(|_| usage())?;
    Ok((ms, b))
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
        hb_rom: concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../upstream/pico-bootrom-rp2040/release/b2.elf"
        )
        .into(),
        boards: 1,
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
        unmodelled: false,
        realtime: false,
        headless: false,
        screen_png: None,
        plug_events: Vec::new(),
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
            "--hb-rom" => o.hb_rom = value("--hb-rom")?,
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
            "--unmodelled" => o.unmodelled = true,
            "--realtime" => o.realtime = true,
            "--headless" => o.headless = true,
            "--screen-png" => o.screen_png = Some(value("--screen-png")?),
            "--unplug" | "--plug" => {
                let (ms, b) = board_at(&value(&a)?)?;
                o.plug_events.push((ms, b, a == "--plug"));
            }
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
    if o.boards + o.forgeaxes + o.hashhammers + o.nerdqaxes > MAX_BOARDS {
        return Err(format!(
            "{MAX_BOARDS} hashboards at most, the firmware's: the OTG's 8 host channels"
        ));
    }
    if o.screen_png.is_some() && !o.headless {
        return Err("--screen-png goes with --headless".into());
    }
    if !o.plug_events.is_empty() && !o.headless {
        return Err("--unplug and --plug go with --headless: the window has buttons".into());
    }
    if let Some(&(_, b, _)) = o
        .plug_events
        .iter()
        .find(|(_, b, _)| *b >= o.boards + o.forgeaxes + o.hashhammers + o.nerdqaxes)
    {
        return Err(format!("--unplug, --plug: no hashboard {b}"));
    }
    o.plug_events.sort_by_key(|&(ms, _, _)| ms);
    Ok(o)
}

/// What the run has on the USB-C host port, as the control board's log
/// line at 0 ms.
pub fn usb_c_line(o: &Options) -> String {
    let mut boards = Vec::new();
    if let Some(hb) = &o.hb {
        boards.push(format!("{} emberOne/00 of {hb}", o.boards));
    }
    if let Some(fa) = &o.forgeaxe {
        boards.push(format!("{} Forge Axe of {fa}", o.forgeaxes));
    }
    if let Some(hh) = &o.hashhammer {
        boards.push(format!(
            "{} {} of {hh}",
            o.hashhammers,
            o.hashhammer_board.name()
        ));
    }
    if let Some(nq) = &o.nerdqaxe {
        boards.push(format!("{} NerdQAxe++ of {nq}", o.nerdqaxes));
    }
    let what = if let Some((last, first)) = boards.split_last() {
        let easy = o
            .easy_bits
            .map(|bits| format!(", {bits} easy bits"))
            .unwrap_or_default();
        let boards = if first.is_empty() {
            last.clone()
        } else {
            format!("{} and {last}", first.join(", "))
        };
        format!(
            "{boards} {}{easy}, {} hashes a slice",
            if o.direct { "alone" } else { "on a hub" },
            o.budget
        )
    } else {
        "nothing (no HB_ELF, --forgeaxe, --hashhammer nor --nerdqaxe)".to_string()
    };
    format!("{:>10.3} ms  [cb] emu: on the USB-C host port: {what}", 0.0)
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
    println!("{}", usb_c_line(&o));
    let mut miner = Miner::new(&o, pool)?;
    let started = Instant::now();
    let mut pace = Pace::new(miner.now());
    let mut lines = Vec::new();
    let mut plug_events = o.plug_events.iter().peekable();
    let slices = o.ms * PS_PER_MS / SLICE_PS;
    for slice in 0..slices {
        while let Some(&&(ms, b, plugged)) = plug_events
            .peek()
            .filter(|e| e.0 * PS_PER_MS <= miner.now())
        {
            plug_events.next();
            miner.plug(b, plugged);
            lines.push(Line {
                source: Source::Hb(b),
                text: format!(
                    "{:>10.3} ms  [hb{b}] emu: hashboard {b} {}",
                    ms as f64,
                    if plugged { "plugged in" } else { "unplugged" }
                ),
            });
        }
        miner.step(&mut lines)?;
        for line in lines.drain(..) {
            let plug = line.text.contains("emu: hashboard");
            if !(o.quiet && matches!(line.source, Source::Hb(_))) || plug {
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
        "{virt:.1} s virtual in {host:.2} s ({:.2}x real time): control board {:.1} MIPS, asleep {:.0} %, PC {:#010x}",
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
    let usb = board.usb();
    println!(
        "USB-C host port: 5 V {}, the OTG {} it{}, port {}, {} frames, {} transactions ({} NAKed)",
        if board.usb_c_5v.load(std::sync::atomic::Ordering::Relaxed) {
            "on"
        } else {
            "off"
        },
        if board
            .usb_c_routed
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            "on"
        } else {
            "not on"
        },
        if usb.host { " in host mode" } else { "" },
        if usb.enabled { "enabled" } else { "disabled" },
        usb.frames,
        usb.transactions,
        usb.naks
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
