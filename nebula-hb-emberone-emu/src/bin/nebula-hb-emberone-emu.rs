//! Runs emberOne/00 hashboards with the hashboard firmware, each driven as
//! the control board drives it (a `nebula_host::session::Session` over the
//! board's USB): its chain started, jobs sent, the shares it finds checked.
//!
//! The jobs come from a test template: each one a new merkle root, so that no
//! two boards nor two jobs hash the same headers.

use std::{collections::HashMap, time::Instant};

use defmt_decoder::{DecodeError, StreamDecoder, Table};
use nebula_hb_emberone_emu::emberone::EmberOne;
use nebula_hicd::{ChainConfig, Job};
use nebula_host::{
    link::MAX_FRAME,
    session::{Event, Session},
    share,
};
use rp2040_rax::rom_image;
use sha2::{Digest, Sha256};

const PS_PER_MS: u64 = 1_000_000_000;

struct Options {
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
}

fn usage() -> String {
    "usage: nebula-hb-emberone-emu [--rom FILE] [--boards N] [--ms N] [--fast] [--trace-uart] [--easy-bits N] \
     [--budget N] [--job-ms N] [--vdd MV] [--freq MHZ] [--ticket N] ELF"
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
            vdd_mv: 4200,
            freq_mhz: 525,
            ticket_difficulty: 256,
            version_mask: 0x1fff_e000,
        },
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
            "--vdd" => o.config.vdd_mv = value("--vdd")? as u16,
            "--freq" => o.config.freq_mhz = value("--freq")? as u16,
            "--ticket" => o.config.ticket_difficulty = value("--ticket")? as u32,
            "-h" | "--help" => return Err(usage()),
            path => o.elf = path.into(),
        }
    }
    if o.elf.is_empty() {
        return Err(usage());
    }
    Ok(o)
}

fn symbol(elf: &[u8], name: &str) -> Option<u32> {
    let obj = goblin::elf::Elf::parse(elf).ok()?;
    obj.syms
        .iter()
        .find(|s| obj.strtab.get_at(s.st_name) == Some(name))
        .map(|s| s.st_value as u32)
}

/// A board and the control board's side of it.
struct Slot<'t> {
    board: EmberOne,
    session: Session,
    decoder: Option<Box<dyn StreamDecoder + Send + Sync + 't>>,
    jobs: HashMap<u32, Job>,
    next_job_ms: Option<u64>,
    valid: u64,
    invalid: u64,
    best: f64,
}

/// The test template's job `n` for board `b`.
fn job(b: usize, n: u32, clean: bool) -> Job {
    let mut seed = Sha256::new();
    seed.update(b"nebula-hb-emberone-emu");
    seed.update(b.to_le_bytes());
    seed.update(n.to_le_bytes());
    let merkle_root: [u8; 32] = seed.finalize().into();
    let mut prev_hash = [0x5a; 32];
    // a previous block hash: its last bytes, the most significant, zero
    prev_hash[24..].fill(0);
    Job {
        id: n,
        version: 0x2000_0000,
        prev_hash,
        merkle_root,
        ntime: 1_764_000_000 + n,
        nbits: 0x1703_0000,
        clean,
    }
}

fn main() -> Result<(), String> {
    let o = options()?;
    let elf = std::fs::read(&o.elf).map_err(|e| format!("{}: {e}", o.elf))?;
    let rom = std::fs::read(&o.rom).map_err(|e| format!("{}: {e}", o.rom))?;
    let rom = rom_image(&rom)?;
    let table = Table::parse(&elf).ok().flatten();
    let rtt = symbol(&elf, "_SEGGER_RTT");
    // nonces at the ticket difficulty, or with the easy leading zero bits
    let threshold = match o.easy_bits {
        Some(bits) => 2f64.powi(bits as i32 - 32),
        None => f64::from(o.config.ticket_difficulty),
    };

    let mut slots = Vec::new();
    for b in 0..o.boards {
        let mut board = EmberOne::new(rom.clone(), &elf, 0xE661_3852_832A_4F00 + b as u64)?;
        board.chip.set_fast(o.fast);
        board.trace_uart = o.trace_uart;
        board.chain.easy_bits = o.easy_bits;
        board.chain.hash_budget = o.budget;
        slots.push(Slot {
            board,
            session: Session::new(o.config),
            decoder: table.as_ref().map(|t| t.new_stream_decoder()),
            jobs: HashMap::new(),
            next_job_ms: None,
            valid: 0,
            invalid: 0,
            best: 0.0,
        });
    }

    let started = Instant::now();
    let mut buf = [0u8; MAX_FRAME];
    for ms in 0..o.ms {
        for (b, slot) in slots.iter_mut().enumerate() {
            if let Some(event) = slot.board.run_for(PS_PER_MS) {
                return Err(format!("board {b} stopped: {event:?}"));
            }
            let now_ms = slot.board.chip.now() / PS_PER_MS;
            let t = slot.board.chip.now() as f64 / PS_PER_MS as f64;
            if let (Some(rtt), Some(decoder)) = (rtt, slot.decoder.as_mut()) {
                let bytes = slot.board.chip.rtt_read(rtt, 0);
                decoder.received(&bytes);
                loop {
                    match decoder.decode() {
                        Ok(frame) => {
                            let level = frame
                                .level()
                                .map(|l| l.as_str().to_uppercase())
                                .unwrap_or_default();
                            println!("{t:>10.3} ms  [{b}] {level:<5} {}", frame.display_message());
                        }
                        Err(DecodeError::UnexpectedEof) => break,
                        Err(DecodeError::Malformed) => println!("[{b}] malformed defmt frame"),
                    }
                }
            }
            for line in std::mem::take(&mut slot.board.trace) {
                println!("{t:>10.3} ms  [{b}] {line}");
            }
            let mut p = slot.board.chip.periph();
            for line in p.usb.take_notes() {
                println!("{t:>10.3} ms  [{b}] {line}");
            }
            let host = &mut p.usb.host;
            if !host.configured() || !host.ports.first().is_some_and(|port| port.vendor) {
                continue;
            }
            for frame in host.take_frames(0) {
                slot.session.handle(&frame, now_ms);
            }
            // a new job now and then
            if slot.session.running() && slot.next_job_ms.is_some_and(|at| now_ms >= at) {
                let n = slot.jobs.len() as u32;
                let j = job(b, n, n == 0);
                slot.jobs.insert(n, j);
                slot.session.send_job(j);
                slot.next_job_ms = Some(now_ms + o.job_ms);
            }
            while let Some(len) = slot.session.poll_transmit(now_ms, &mut buf) {
                host.send_frame(0, &buf[..len]);
            }
            drop(p);
            while let Some(event) = slot.session.next_event() {
                match event {
                    Event::Share(s) => {
                        let Some(j) = slot.jobs.get(&s.job_id) else {
                            println!("{t:>10.3} ms  [{b}] share of unknown job {}", s.job_id);
                            slot.invalid += 1;
                            continue;
                        };
                        let d = share::share_difficulty(j, s.version, s.nonce);
                        if d >= threshold {
                            slot.valid += 1;
                            slot.best = slot.best.max(d);
                        } else {
                            slot.invalid += 1;
                            println!(
                                "{t:>10.3} ms  [{b}] INVALID share: job {} version {:08x} nonce {:08x} chip {:?}, difficulty {d:.3e}",
                                s.job_id, s.version, s.nonce, s.chip
                            );
                        }
                    }
                    Event::Started(n) => {
                        println!("{t:>10.3} ms  [{b}] chain started, {n} chips");
                        slot.next_job_ms = Some(now_ms);
                    }
                    Event::Status(s) => println!(
                        "{t:>10.3} ms  [{b}] status: hashing {} {} MHz, VIN {} mV VDD {} mV {} mA, temps {:?} {:?} {:?}, jobs {} nonces {} dropped {}",
                        s.hashing,
                        s.freq_mhz,
                        s.vin_mv,
                        s.vdd_mv,
                        s.idd_ma,
                        s.temp_left,
                        s.temp_right,
                        s.temp_asic,
                        s.jobs,
                        s.nonces,
                        s.rx_dropped
                    ),
                    other => println!("{t:>10.3} ms  [{b}] {other:?}"),
                }
            }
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
    for (b, slot) in slots.iter().enumerate() {
        let chain = &slot.board.chain;
        let (board_t, chip_t) = slot.board.temperatures();
        println!(
            "board {b}: {} jobs sent, {} taken by the chips, {} hashes, {} nonces found, {} valid share(s), {} invalid, best difficulty {:.3e}, {:.1} °C board {:.1} °C chips, {:.1} MIPS",
            slot.jobs.len(),
            chain.jobs_received,
            chain.hashes,
            chain.nonces_found,
            slot.valid,
            slot.invalid,
            slot.best,
            board_t,
            chip_t,
            slot.board.chip.instructions as f64 / host / 1e6,
        );
    }
    Ok(())
}
