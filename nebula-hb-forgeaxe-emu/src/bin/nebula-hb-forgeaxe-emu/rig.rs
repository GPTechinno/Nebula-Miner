//! The boards and the control board's side of each: a
//! `nebula_host::session::Session` over the board's USB that starts its chain,
//! sends it jobs and checks the shares it finds.
//!
//! The jobs come from a test template: each one a new merkle root, so that no
//! two boards nor two jobs hash the same headers.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

use nebula_emu_common::{logs::Logs, view::LedState};
use nebula_hb_forgeaxe_emu::{
    forgeaxe::ForgeAxe,
    view::{BoardView, Viewer},
};
use nebula_hicd::{DiagConfig, DiagState, DiagStatus, Job, Point};
use nebula_host::{
    link::MAX_FRAME,
    session::{Event, Session},
    share,
};
use sha2::{Digest, Sha256};

use crate::Options;

const PS_PER_MS: u64 = 1_000_000_000;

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
    /// The board's diagnosis, running or kept.
    pub diag: Option<DiagStatus>,
    /// The points it keeps.
    pub points: Vec<Point>,
    /// The power it was last given, mW.
    pub power_mw: Option<u32>,
}

/// A board and the control board's side of it.
struct Slot {
    board: ForgeAxe,
    session: Session,
    logs: Logs,
    viewer: Viewer,
    jobs: HashMap<u32, Job>,
    next_job_ms: Option<u64>,
    host: HostView,
    /// The diagnosis to ask for, once.
    diag: Option<DiagConfig>,
    /// The next of the powers to give, and when.
    next_power: usize,
    next_power_ms: Option<u64>,
    /// Where what its flash keeps goes.
    flash: Option<PathBuf>,
}

pub struct Rig {
    slots: Vec<Slot>,
    /// Nonces at the ticket difficulty, or with the easy leading zero bits.
    threshold: f64,
    job_ms: u64,
    powers: Vec<u32>,
    power_ms: u64,
    stop_ms: Option<u64>,
    ms: u64,
}

/// The test template's job `n` for board `b`.
fn job(b: usize, n: u32, clean: bool) -> Job {
    let mut seed = Sha256::new();
    seed.update(b"nebula-hb-forgeaxe-emu");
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
        let elf = std::fs::read(&o.elf).map_err(|e| format!("{}: {e}", o.elf))?;
        let mut slots = Vec::new();
        for b in 0..o.boards {
            let flash = o.flash.as_ref().map(|f| match b {
                0 => PathBuf::from(f),
                _ => PathBuf::from(format!("{f}.{b}")),
            });
            let kept = match &flash {
                Some(f) if f.exists() => {
                    std::fs::read(f).map_err(|e| format!("{}: {e}", f.display()))?
                }
                _ => Vec::new(),
            };
            let mut board = ForgeAxe::with_kept(&elf, 0xF0A6_E000_0000_0000 + b as u64, kept)?;
            board.chip.set_fast(o.fast);
            board.trace_uart = o.trace_uart;
            board.chain.set_easy_bits(o.easy_bits);
            board.chain.model().set_aged(o.aged_mv as f64);
            board.line.hash_budget = o.budget;
            slots.push(Slot {
                board,
                session: Session::new(o.config),
                logs: Logs::new(&elf)?,
                viewer: Viewer::default(),
                jobs: HashMap::new(),
                next_job_ms: None,
                host: HostView::default(),
                diag: o.diag,
                next_power: 0,
                next_power_ms: None,
                flash,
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
            powers: o.powers.clone(),
            power_ms: o.power_ms,
            stop_ms: o.stop_ms,
            ms: 0,
        })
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
        for (b, slot) in self.slots.iter_mut().enumerate() {
            if let Some(event) = slot.board.run_for(PS_PER_MS) {
                return Err(format!("board {b} stopped: {event:?}"));
            }
            let now_ms = slot.board.chip.now() / PS_PER_MS;
            let t = slot.board.chip.now() as f64 / PS_PER_MS as f64;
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
            // the session keeps a few events only: taken after each frame
            let mut events = Vec::new();
            for frame in host.take_frames(0) {
                slot.session.handle(&frame, now_ms);
                events.extend(std::iter::from_fn(|| slot.session.next_event()));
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
            // the powers, one after another
            if slot.session.running()
                && slot.next_power_ms.is_none_or(|at| now_ms >= at)
                && let Some(&mw) = self.powers.get(slot.next_power)
                && slot.session.set_power(Some(mw))
            {
                out.push(format!("{t:>10.3} ms  [{b}] {mw} mW allowed"));
                slot.host.power_mw = Some(mw);
                slot.next_power += 1;
                slot.next_power_ms = Some(now_ms + self.power_ms);
            }
            if self.stop_ms == Some(now_ms) {
                out.push(format!("{t:>10.3} ms  [{b}] stop asked"));
                slot.session.stop();
            }
            while let Some(len) = slot.session.poll_transmit(now_ms, &mut buf) {
                host.send_frame(0, &buf[..len]);
            }
            drop(p);
            events.extend(std::iter::from_fn(|| slot.session.next_event()));
            for event in events {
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
                        "{t:>10.3} ms  [{b}] status: hashing {} {} MHz, VIN {} mV VDD {} mV {} mA, {:?} mW, temps {:?} {:?} {:?}, jobs {} nonces {} dropped {}",
                        s.hashing,
                        s.freq_mhz,
                        s.vin_mv,
                        s.vdd_mv,
                        s.idd_ma,
                        s.power_mw,
                        s.temp_left,
                        s.temp_right,
                        s.temp_asic,
                        s.jobs,
                        s.nonces,
                        s.rx_dropped
                    )),
                    Event::Points(n) => {
                        out.push(format!("{t:>10.3} ms  [{b}] {n} point(s)"));
                        for p in &slot.session.points {
                            out.push(format!(
                                "{:>4} MHz {:>4} mV: {:>6.2} W {:>7.1} GH/s {:>5.2} J/TH, {} ppm wrong, die {:.1} °C, fan {} %",
                                p.setting.freq_mhz,
                                p.setting.vdd_mv,
                                f64::from(p.power_mw) / 1e3,
                                p.hashrate_ghs,
                                f64::from(p.power_mw) / f64::from(p.hashrate_ghs),
                                p.errors_ppm,
                                f64::from(p.die_temp) / 100.0,
                                p.fan_pct
                            ));
                        }
                        if let Some(config) = slot.diag.take() {
                            slot.session.diagnose(config);
                        } else if slot.session.diag.is_some_and(|d| d.state != DiagState::None)
                            && let Some(f) = &slot.flash
                        {
                            std::fs::write(f, slot.board.kept())
                                .map_err(|e| format!("{}: {e}", f.display()))?;
                        }
                    }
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
            .map(|s| {
                let host = HostView {
                    diag: s.session.diag,
                    points: s.session.points.to_vec(),
                    ..s.host.clone()
                };
                (s.viewer.view(&s.board), host)
            })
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
                    "board {b}: {} jobs sent, {} taken by the chips, {} hashes, {} nonces found, {} valid share(s), {} invalid, best difficulty {:.3e}, by chip {:?}, {:.2} V in, {:.3} V {:.1} A out, {:.1} °C board {:.1} °C hottest die, fans {:.0} {:.0} RPM, heartbeat {}, ring {} {:?}, LEDs {:?}, {:.1} MIPS",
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
                    die_t,
                    slot.board.fan_rpm()[0],
                    slot.board.fan_rpm()[1],
                    slot.board.heartbeat(),
                    LedState::of(slot.board.ring()).label(),
                    slot.board.ring(),
                    slot.board.leds(),
                    slot.board.chip.instructions as f64 / host_s / 1e6,
                )
            })
            .collect()
    }
}
