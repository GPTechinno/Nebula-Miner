//! The Nebula miner emulated: the control board (a NUCLEO-H743ZI2 on
//! stm32h7-rax running `nebula-cb`), emberOne/00 hashboards (rp2040-rax
//! running `nebula-hb-emberone`) on a USB hub on its OTG FS port, a network
//! to the host, and a test Stratum V1 pool on the host.
//!
//! `nebula-cb` takes its pool at build time: build it with
//! `POOL_HOST=10.0.2.2 POOL_PORT=<--pool-port>` for the test pool.

mod hub;
mod logs;
mod nucleo;
mod phy;
mod pool;

use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use nebula_hb_emberone_emu::emberone::EmberOne;
use rp2040_rax::rom_image;
use stm32h7_rax::devices::otg::UsbBus;

use crate::{
    hub::{Direct, Hub, Rp2040Port},
    logs::Logs,
    nucleo::Nucleo,
};

const PS_PER_US: u64 = 1_000_000;
const PS_PER_MS: u64 = 1_000 * PS_PER_US;
/// The boards run in turn, this long each.
const SLICE_PS: u64 = 100 * PS_PER_US;

struct Options {
    rom: String,
    cb: String,
    hb: String,
    boards: usize,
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
}

fn usage() -> String {
    "usage: nebula-cb-emu [--rom FILE] [--boards N] [--direct] [--ms N] [--fast] [--easy-bits N] \
     [--budget N] [--pool-port P | --no-pool] [--pool-diff D] [--job-s S] [--quiet] [--trace-net] CB_ELF HB_ELF"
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
        hb: String::new(),
        boards: 2,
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
            "-h" | "--help" => return Err(usage()),
            path => elfs.push(path.to_string()),
        }
    }
    let [cb, hb] = <[String; 2]>::try_from(elfs).map_err(|_| usage())?;
    o.cb = cb;
    o.hb = hb;
    if o.direct {
        o.boards = 1;
    }
    if o.boards > 7 {
        return Err("seven hashboards at most, the hub's ports".into());
    }
    Ok(o)
}

fn main() -> Result<(), String> {
    let o = options()?;
    let read = |path: &str| std::fs::read(path).map_err(|e| format!("{path}: {e}"));
    let cb_elf = read(&o.cb)?;
    let hb_elf = read(&o.hb)?;
    let rom = rom_image(&read(&o.rom)?)?;

    let pool = match o.pool_port {
        Some(port) => {
            let stats = pool::start(port, o.pool_difficulty, Duration::from_secs(o.job_s))
                .map_err(|e| format!("pool on port {port}: {e}"))?;
            println!(
                "pool on 127.0.0.1:{port} (10.0.2.2:{port} from the board), difficulty {}",
                o.pool_difficulty
            );
            Some(stats)
        }
        None => None,
    };

    let mut boards = Vec::new();
    let mut hb_logs = Vec::new();
    for b in 0..o.boards {
        let mut board = EmberOne::new(rom.clone(), &hb_elf, 0xE661_3852_832A_4F00 + b as u64)?;
        board.chip.set_fast(o.fast);
        board.chain.easy_bits = o.easy_bits;
        board.chain.hash_budget = o.budget;
        board.chip.periph().usb.external_host = true;
        boards.push(board);
        hb_logs.push(Logs::new(&hb_elf)?);
    }
    let vbus = Arc::new(AtomicBool::new(false));
    let devices: Vec<Rp2040Port> = boards
        .iter()
        .map(|b| Rp2040Port(b.chip.periph_handle()))
        .collect();
    let mut notes = None;
    let bus: Box<dyn UsbBus> = if o.direct {
        let device = devices.into_iter().next().ok_or("--direct needs a board")?;
        Box::new(Direct {
            device,
            vbus: vbus.clone(),
        })
    } else {
        let hub = Hub::new(devices, vbus.clone());
        notes = Some(hub.notes.clone());
        Box::new(hub)
    };
    let mut nucleo = Nucleo::new(&cb_elf, bus, vbus)?;
    nucleo.machine.set_fast(o.fast);
    nucleo.bus_notes = notes;
    nucleo.trace_net = o.trace_net;

    let started = Instant::now();
    let mut leds = [false; 3];
    let slices = o.ms * PS_PER_MS / SLICE_PS;
    for slice in 0..slices {
        let out = nucleo.run(SLICE_PS);
        let t = nucleo.machine.now() as f64 / PS_PER_MS as f64;
        for line in out.lines {
            println!("{t:>10.3} ms  [cb] {line}");
        }
        if let Some(e) = out.event {
            return Err(format!("the control board stopped: {e:?}"));
        }
        if nucleo.leds != leds {
            leds = nucleo.leds;
            let names = ["green", "yellow", "red"];
            let lit: Vec<&str> = names
                .iter()
                .zip(leds)
                .filter(|(_, l)| *l)
                .map(|(n, _)| *n)
                .collect();
            println!(
                "{t:>10.3} ms  [cb] LEDs: {}",
                if lit.is_empty() {
                    "off".into()
                } else {
                    lit.join(" ")
                }
            );
        }
        for (b, (board, logs)) in boards.iter_mut().zip(hb_logs.iter_mut()).enumerate() {
            if let Some(e) = board.run_for(SLICE_PS) {
                return Err(format!("hashboard {b} stopped: {e:?}"));
            }
            let rtt = logs.rtt();
            let bytes = rtt.map(|a| board.chip.rtt_read(a, 0)).unwrap_or_default();
            for line in logs.decode(&bytes) {
                if !o.quiet {
                    println!("{t:>10.3} ms  [hb{b}] {line}");
                }
            }
            for line in board.chip.periph().usb.take_notes() {
                if !o.quiet {
                    println!("{t:>10.3} ms  [hb{b}] {line}");
                }
            }
        }
        if let Some(stats) = &pool {
            for line in stats.lock().unwrap().lines.drain(..) {
                println!("{t:>10.3} ms  {line}");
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
    println!(
        "{:.1} s virtual in {host:.1} s: control board {:.1} MIPS, asleep {:.0} %",
        o.ms as f64 / 1000.0,
        nucleo.machine.instructions as f64 / host / 1e6,
        100.0 * nucleo.machine.asleep as f64 / nucleo.machine.now().max(1) as f64
    );
    for (b, board) in boards.iter().enumerate() {
        let c = &board.chain;
        println!(
            "hashboard {b}: {} jobs taken by the chips, {} hashes, {} nonces found",
            c.jobs_received, c.hashes, c.nonces_found
        );
    }
    if let Some(stats) = &pool {
        let s = stats.lock().unwrap();
        println!(
            "pool: {} shares accepted, {} rejected, best difficulty {:.3e}",
            s.accepted, s.rejected, s.best
        );
    }
    Ok(())
}
