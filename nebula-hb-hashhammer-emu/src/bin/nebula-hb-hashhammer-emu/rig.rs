//! The boards and the control board's side of each: a
//! `nebula_host::session::Session` over the board's USB that starts its chain,
//! sends it jobs and checks the shares it finds.
//!
//! The jobs come from a test template: each one a new merkle root, so that no
//! two boards nor two jobs hash the same headers.

use std::collections::{BTreeMap, HashMap};

use nebula_emu_common::logs::Logs;
use nebula_hb_hashhammer_emu::{
    hashhammer::{HashHammer, Pins},
    view::{BoardView, Viewer},
};
use nebula_hicd::Job;
use nebula_host::{
    link::MAX_FRAME,
    session::{Event, Session},
    share,
};
use rp2040_rax::rom_image;
use sha2::{Digest, Sha256};

use crate::Options;

const PS_PER_MS: u64 = 1_000_000_000;
/// What a die that runs away gains, °C.
const RUNAWAY: f64 = 200.0;

/// What the control board's side of a board did.
#[derive(Clone, Debug, Default)]
pub struct HostView {
    /// The chips the chain started with.
    pub started: Option<u8>,
    pub jobs_sent: usize,
    pub valid: u64,
    pub invalid: u64,
    pub best: f64,
    /// Valid shares by the chip that found them, from the first of the
    /// chain (`None`: the board did not tell).
    pub by_chip: BTreeMap<Option<u8>, u64>,
}

/// A board and the control board's side of it.
struct Slot {
    board: HashHammer,
    session: Session,
    logs: Logs,
    viewer: Viewer,
    pins: Pins,
    jobs: HashMap<u32, Job>,
    next_job_ms: Option<u64>,
    host: HostView,
}

pub struct Rig {
    slots: Vec<Slot>,
    /// Nonces at the ticket difficulty, or with the easy leading zero bits.
    threshold: f64,
    job_ms: u64,
    /// Every board's 12 V goes off, then on again, at these ms.
    supply_off: Option<u64>,
    supply_on: Option<u64>,
    /// When the first chip's die runs away.
    hot_die: Option<u64>,
    ms: u64,
}

/// The test template's job `n` for board `b`.
fn job(b: usize, n: u32, clean: bool) -> Job {
    let mut seed = Sha256::new();
    seed.update(b"nebula-hb-hashhammer-emu");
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

impl Rig {
    pub fn new(o: &Options) -> Result<Self, String> {
        let rom = std::fs::read(&o.rom).map_err(|e| format!("{}: {e}", o.rom))?;
        let rom = rom_image(&rom)?;
        let elf = std::fs::read(&o.elf).map_err(|e| format!("{}: {e}", o.elf))?;
        let mut slots = Vec::new();
        for b in 0..o.boards {
            let mut board =
                HashHammer::new(o.model, rom.clone(), &elf, 0xD7F0_4A70_0000_0000 + b as u64)?;
            board.open_diode = o.open_diode;
            if let Some(over) = o.diode_over {
                board.diode_over[0] = over as f64;
            }
            board.chip.set_fast(o.fast);
            board.trace_uart = o.trace_uart;
            board.chain.set_easy_bits(o.easy_bits);
            board.line.hash_budget = o.budget;
            slots.push(Slot {
                board,
                session: Session::new(o.config),
                logs: Logs::new(&elf)?,
                viewer: Viewer::default(),
                pins: Pins::default(),
                jobs: HashMap::new(),
                next_job_ms: None,
                host: HostView::default(),
            });
        }
        Ok(Self {
            slots,
            threshold: match o.easy_bits {
                // a hash with that many leading zero bits is below 2^(256 - bits),
                // and difficulty 1 is the target 0xFFFF << 208
                Some(bits) => 2f64.powi(bits as i32 - 32) * 65535.0 / 65536.0,
                None => f64::from(o.config.ticket_difficulty),
            },
            job_ms: o.job_ms,
            supply_off: o.supply_off,
            supply_on: o.supply_on,
            hot_die: o.hot_die,
            ms: 0,
        })
    }

    /// Board `b`'s 12 V goes off, or on again.
    pub fn toggle_supply(&mut self, b: usize) {
        if let Some(slot) = self.slots.get_mut(b) {
            slot.board.supply = !slot.board.supply;
        }
    }

    /// Virtual time, ms.
    pub fn ms(&self) -> u64 {
        self.ms
    }

    pub fn instructions(&self) -> u64 {
        self.slots.iter().map(|s| s.board.chip.instructions).sum()
    }

    /// Runs every board 1 ms; the lines they logged.
    pub fn step(&mut self, out: &mut Vec<String>) -> Result<(), String> {
        let mut buf = [0u8; MAX_FRAME];
        for (at, on) in [(self.supply_off, false), (self.supply_on, true)] {
            if at == Some(self.ms) {
                out.push(format!(
                    "{:>10.3} ms  emu: every board's 12 V {}",
                    self.ms as f64,
                    if on { "on" } else { "off" }
                ));
                for slot in &mut self.slots {
                    slot.board.supply = on;
                }
            }
        }
        if self.hot_die == Some(self.ms) {
            out.push(format!(
                "{:>10.3} ms  emu: every board's first die runs away",
                self.ms as f64
            ));
            for slot in &mut self.slots {
                slot.board.extra_heat = RUNAWAY;
            }
        }
        for (b, slot) in self.slots.iter_mut().enumerate() {
            if let Some(event) = slot.board.run_for(PS_PER_MS) {
                return Err(format!("board {b} stopped: {event:?}"));
            }
            let now_ms = slot.board.chip.now() / PS_PER_MS;
            let t = slot.board.chip.now() as f64 / PS_PER_MS as f64;
            let (pins, was) = (slot.board.pins(), slot.pins);
            slot.pins = pins;
            for (on, before, what) in [
                (
                    pins.alarm,
                    was.alarm,
                    "a die is above its sensor's second limit",
                ),
                (
                    pins.fed,
                    was.fed,
                    "the module feeds the board without its 12 V",
                ),
                (
                    pins.conflict,
                    was.conflict,
                    "the expander drives a pin of the board's",
                ),
            ] {
                if on != before {
                    let no = if on { "" } else { "no longer: " };
                    out.push(format!("{t:>10.3} ms  [{b}] emu: {no}{what}"));
                }
            }
            if let Some(rtt) = slot.logs.rtt() {
                let bytes = slot.board.chip.rtt_read(rtt, 0);
                for line in slot.logs.decode(&bytes) {
                    out.push(format!("{t:>10.3} ms  [{b}] {line}"));
                }
            }
            for line in std::mem::take(&mut slot.board.trace) {
                out.push(format!("{t:>10.3} ms  [{b}] {line}"));
            }
            let mut p = slot.board.chip.periph();
            for line in p.usb.take_notes() {
                out.push(format!("{t:>10.3} ms  [{b}] {line}"));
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
                slot.host.jobs_sent += 1;
                slot.next_job_ms = Some(now_ms + self.job_ms);
            }
            while let Some(len) = slot.session.poll_transmit(now_ms, &mut buf) {
                host.send_frame(0, &buf[..len]);
            }
            drop(p);
            while let Some(event) = slot.session.next_event() {
                let host = &mut slot.host;
                match event {
                    Event::Share(s) => {
                        let Some(j) = slot.jobs.get(&s.job_id) else {
                            out.push(format!("{t:>10.3} ms  [{b}] share of unknown job {}", s.job_id));
                            host.invalid += 1;
                            continue;
                        };
                        let d = share::share_difficulty(j, s.version, s.nonce);
                        if d >= self.threshold {
                            host.valid += 1;
                            host.best = host.best.max(d);
                            *host.by_chip.entry(s.chip).or_default() += 1;
                        } else {
                            host.invalid += 1;
                            out.push(format!(
                                "{t:>10.3} ms  [{b}] INVALID share: job {} version {:08x} nonce {:08x} chip {:?}, difficulty {d:.3e}",
                                s.job_id, s.version, s.nonce, s.chip
                            ));
                        }
                    }
                    Event::Started(n) => {
                        out.push(format!("{t:>10.3} ms  [{b}] chain started, {n} chips"));
                        host.started = Some(n);
                        slot.next_job_ms = Some(now_ms);
                    }
                    Event::Status(s) => out.push(format!(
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
                    )),
                    other => out.push(format!("{t:>10.3} ms  [{b}] {other:?}")),
                }
            }
        }
        self.ms += 1;
        Ok(())
    }

    /// What each board shows, and its control board's side.
    pub fn views(&mut self) -> Vec<(BoardView, HostView)> {
        self.slots
            .iter_mut()
            .map(|s| (s.viewer.view(&s.board), s.host.clone()))
            .collect()
    }

    /// The summary of each board.
    pub fn summary(&self, host_s: f64) -> Vec<String> {
        self.slots
            .iter()
            .enumerate()
            .map(|(b, slot)| {
                let chain = slot.board.chain.stats();
                let (board_t, die_t) = slot.board.temperatures();
                let (vin, vout, iout) = slot.board.power();
                format!(
                    "board {b}: {} jobs sent, {} taken by the chips, {} hashes, {} nonces found, {} valid share(s), {} invalid, best difficulty {:.3e}, by chip {:?}, {:.2} V in, {:.3} V {:.1} A out, {:.1} °C board, dies {:.1?} °C ({:.1} hottest), regulator {:.1} °C, fan {:.0} RPM, {:?}, {:.1} MIPS",
                    slot.host.jobs_sent,
                    chain.jobs,
                    chain.hashes,
                    chain.nonces,
                    slot.host.valid,
                    slot.host.invalid,
                    slot.host.best,
                    slot.host.by_chip,
                    vin,
                    vout,
                    iout,
                    board_t,
                    slot.board.die_temperatures(),
                    die_t,
                    slot.board.vrm_temperature(),
                    slot.board.fan_rpm(),
                    slot.board.pins(),
                    slot.board.chip.instructions as f64 / host_s / 1e6,
                )
            })
            .collect()
    }
}
