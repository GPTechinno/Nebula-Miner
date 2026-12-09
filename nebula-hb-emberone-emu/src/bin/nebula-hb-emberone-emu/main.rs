//! Runs emberOne/00 hashboards with the hashboard firmware, each driven as
//! the control board drives it (a `nebula_host::session::Session` over the
//! board's USB): its chain started, jobs sent, the shares it finds checked.
//!
//! In a window by default: each board rendered with its LED lit, what it
//! measures and does, and the logs; `--headless` prints the logs and a
//! summary instead.

mod rig;
mod window;

use std::time::Instant;

use nebula_hicd::ChainConfig;

use crate::rig::Rig;

pub struct Options {
    rom: String,
    elf: String,
    boards: usize,
    ms: u64,
    fast: bool,
    trace_uart: bool,
    easy_bits: Option<u32>,
    budget: u64,
    job_ms: u64,
    config: ChainConfig,
    headless: bool,
    realtime: bool,
}

fn usage() -> String {
    "usage: nebula-hb-emberone-emu [--rom FILE] [--boards N] [--ms N] [--fast] [--trace-uart] [--easy-bits N] \
     [--budget N] [--job-ms N] [--vdd MV] [--freq MHZ] [--ticket N] [--headless] [--realtime] ELF"
        .into()
}

fn options() -> Result<Options, String> {
    let mut o = Options {
        rom: concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../upstream/pico-bootrom-rp2040/release/b2.elf"
        )
        .into(),
        elf: String::new(),
        boards: 1,
        ms: 10_000,
        fast: false,
        trace_uart: false,
        easy_bits: None,
        budget: 2000,
        job_ms: 5_000,
        config: ChainConfig {
            vdd_mv: None,
            freq_mhz: None,
            ticket_difficulty: 256,
            version_mask: 0x1fff_e000,
        },
        headless: false,
        realtime: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| -> Result<u64, String> {
            args.next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| format!("{name} N"))
        };
        match a.as_str() {
            "--rom" => o.rom = args.next().ok_or("--rom FILE")?,
            "--boards" => o.boards = value("--boards")? as usize,
            "--ms" => o.ms = value("--ms")?,
            "--fast" => o.fast = true,
            "--trace-uart" => o.trace_uart = true,
            "--easy-bits" => o.easy_bits = Some(value("--easy-bits")? as u32),
            "--budget" => o.budget = value("--budget")?,
            "--job-ms" => o.job_ms = value("--job-ms")?,
            "--vdd" => o.config.vdd_mv = Some(value("--vdd")? as u16),
            "--freq" => o.config.freq_mhz = Some(value("--freq")? as u16),
            "--ticket" => o.config.ticket_difficulty = value("--ticket")? as u32,
            "--headless" => o.headless = true,
            "--realtime" => o.realtime = true,
            "-h" | "--help" => return Err(usage()),
            path => o.elf = path.into(),
        }
    }
    if o.elf.is_empty() {
        return Err(usage());
    }
    Ok(o)
}

fn main() -> Result<(), String> {
    let o = options()?;
    if !o.headless {
        window::run(o);
        return Ok(());
    }
    let mut rig = Rig::new(&o)?;
    let started = Instant::now();
    let mut lines = Vec::new();
    for ms in 0..o.ms {
        rig.step(&mut lines)?;
        for line in lines.drain(..) {
            println!("{line}");
        }
        if ms > 0 && ms % 10_000 == 0 {
            let host = started.elapsed().as_secs_f64();
            println!("--- {} s virtual in {host:.1} s", ms / 1000);
        }
    }
    let host = started.elapsed().as_secs_f64();
    println!(
        "{:.1} s virtual in {host:.1} s, {} board(s)",
        o.ms as f64 / 1000.0,
        o.boards
    );
    for line in rig.summary(host) {
        println!("{line}");
    }
    Ok(())
}
