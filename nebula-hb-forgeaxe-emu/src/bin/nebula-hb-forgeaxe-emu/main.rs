//! Runs Forge Axe hashboards with the hashboard firmware, each driven as the
//! control board drives it (a `nebula_host::session::Session` over the
//! board's USB): its chain started, jobs sent, the shares it finds checked.
//! `--diag` has it diagnose itself first, `--power` gives it the power it
//! may take.
//!
//! In a window by default: each board drawn with its ring and LEDs lit, what
//! it measures and does, and the logs; `--headless` prints the logs and a
//! summary instead.

mod rig;
mod window;

use std::time::Instant;

use nebula_hicd::{ChainConfig, DiagConfig};

use crate::rig::Rig;

pub struct Options {
    elf: String,
    boards: usize,
    ms: u64,
    fast: bool,
    trace_uart: bool,
    easy_bits: Option<u32>,
    budget: u64,
    job_ms: u64,
    config: ChainConfig,
    /// The boards diagnose themselves once their chain runs.
    diag: Option<DiagConfig>,
    /// The powers the boards may take, mW: each for `power_ms`.
    powers: Vec<u32>,
    power_ms: u64,
    /// When the boards are stopped for good, ms.
    stop_ms: Option<u64>,
    /// The chips need that much more supply than new ones, mV.
    aged_mv: u64,
    /// The flash's kept end is read from there and written back.
    flash: Option<String>,
    headless: bool,
    realtime: bool,
}

fn usage() -> String {
    "usage: nebula-hb-forgeaxe-emu [--boards N] [--ms N] [--fast] [--trace-uart] [--easy-bits N] \
     [--budget N] [--job-ms N] [--vdd MV] [--freq MHZ] [--ticket N] \
     [--diag] [--diag-min MHZ] [--diag-max MHZ] [--power W]... [--power-ms N] [--stop MS] [--flash FILE] [--aged MV] \
     [--headless] [--realtime] ELF"
        .into()
}

fn options() -> Result<Options, String> {
    let mut o = Options {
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
        diag: None,
        powers: Vec::new(),
        power_ms: 120_000,
        stop_ms: None,
        aged_mv: 0,
        flash: None,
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
            "--diag" => {
                o.diag.get_or_insert_default();
            }
            "--diag-min" => {
                o.diag.get_or_insert_default().freq_min_mhz = Some(value("--diag-min")? as u16)
            }
            "--diag-max" => {
                o.diag.get_or_insert_default().freq_max_mhz = Some(value("--diag-max")? as u16)
            }
            "--power" => o.powers.push(value("--power")? as u32 * 1000),
            "--power-ms" => o.power_ms = value("--power-ms")?,
            "--stop" => o.stop_ms = Some(value("--stop")?),
            "--aged" => o.aged_mv = value("--aged")?,
            "--flash" => o.flash = Some(args.next().ok_or("--flash FILE")?),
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
