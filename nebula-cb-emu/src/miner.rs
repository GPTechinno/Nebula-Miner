//! The whole miner: the NUCLEO and the hashboards on its USB port, run in turn
//! by slices of virtual time; what each logged, and what the window shows.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use nebula_emu_common::logs::Logs;
use nebula_test_pool::Stats;
use nebula_usb_hub::{
    Bus, Device,
    hashboard::{Hashboard, View, Viewer},
};
use rp2040_rax::rom_image;
use stm32h7_rax::devices::otg::UsbBus;

use crate::{
    Options,
    hub::{Direct, Hub, OnOtg, Plugs, plugs},
    nucleo::Nucleo,
};

const PS_PER_US: u64 = 1_000_000;
pub const PS_PER_MS: u64 = 1_000 * PS_PER_US;
/// The boards run in turn, this long each.
pub const SLICE_PS: u64 = 100 * PS_PER_US;

/// Who logged a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The control board, and the emulation around it.
    Cb,
    /// A hashboard.
    Hb(usize),
    Pool,
}

pub struct Line {
    pub source: Source,
    pub text: String,
}

/// A hashboard as the window shows it.
#[derive(Clone, Debug, Default)]
pub struct PortView {
    pub board: View,
    /// Its design: `emberOne/00`, `Forge Axe`, `HashHammer 8x70 v3`,
    /// `NerdQAxe++`.
    pub name: &'static str,
    pub plugged: bool,
    /// Its USB address, 0 before the control board gives it one.
    pub address: u8,
}

pub struct Miner {
    pub nucleo: Nucleo,
    pub boards: Vec<Hashboard>,
    hb_logs: Vec<Logs>,
    viewers: Vec<Viewer>,
    pool: Option<Arc<Mutex<Stats>>>,
    pub plugs: Plugs,
    /// The boards are on the root port, without a hub.
    pub direct: bool,
    leds: [bool; 3],
}

impl Miner {
    /// The miner of `o`, its control board on `pool`.
    pub fn new(o: &Options, pool: Option<Arc<Mutex<Stats>>>) -> Result<Self, String> {
        let read = |path: &str| std::fs::read(path).map_err(|e| format!("{path}: {e}"));
        let cb_elf = read(&o.cb)?;
        let mut boards = Vec::new();
        let mut hb_logs = Vec::new();
        // the RP2040's boot ROM, which the emberOne/00, the HashHammer and the
        // NerdQAxe++ boot from
        let rom = if o.hb.is_some() || o.hashhammer.is_some() || o.nerdqaxe.is_some() {
            rom_image(&read(&o.rom)?)?
        } else {
            Vec::new()
        };
        if let Some(hb) = &o.hb {
            let hb_elf = read(hb)?;
            for b in 0..o.boards {
                let id = 0xE661_3852_832A_4F00 + b as u64;
                boards.push(Hashboard::emberone(rom.clone(), &hb_elf, id)?);
                hb_logs.push(Logs::new(&hb_elf)?);
            }
        }
        if let Some(fa) = &o.forgeaxe {
            let fa_elf = read(fa)?;
            for b in 0..o.forgeaxes {
                boards.push(Hashboard::forgeaxe(
                    &fa_elf,
                    0xF0A6_E000_0000_0000 + b as u64,
                )?);
                hb_logs.push(Logs::new(&fa_elf)?);
            }
        }
        if let Some(hh) = &o.hashhammer {
            let hh_elf = read(hh)?;
            for b in 0..o.hashhammers {
                let id = 0xD7F0_4A70_0000_0000 + b as u64;
                boards.push(Hashboard::hashhammer(
                    o.hashhammer_board,
                    rom.clone(),
                    &hh_elf,
                    id,
                )?);
                hb_logs.push(Logs::new(&hh_elf)?);
            }
        }
        if let Some(nq) = &o.nerdqaxe {
            let nq_elf = read(nq)?;
            for b in 0..o.nerdqaxes {
                let id = 0x4E51_A0E5_0000_0000 + b as u64;
                boards.push(Hashboard::nerdqaxe(rom.clone(), &nq_elf, id)?);
                hb_logs.push(Logs::new(&nq_elf)?);
            }
        }
        for board in &mut boards {
            board.set_fast(o.fast);
            board.set_easy_bits(o.easy_bits);
            board.set_hash_budget(o.budget);
        }
        let vbus = Arc::new(AtomicBool::new(false));
        let plugs = plugs(boards.len());
        let devices: Vec<Box<dyn Device>> = boards.iter().map(Hashboard::port).collect();
        let mut notes = None;
        let bus: Box<dyn Bus> = if o.direct {
            let device = devices.into_iter().next().ok_or("--direct needs a board")?;
            Box::new(Direct {
                device,
                vbus: vbus.clone(),
                plugs: plugs.clone(),
            })
        } else {
            let hub = Hub::new(devices, vbus.clone(), plugs.clone());
            notes = Some(hub.notes.clone());
            Box::new(hub)
        };
        let bus: Box<dyn UsbBus> = Box::new(OnOtg(bus));
        let mut nucleo = Nucleo::new(&cb_elf, bus, vbus)?;
        nucleo.machine.set_fast(o.fast);
        nucleo.bus_notes = notes;
        nucleo.trace_net = o.trace_net;
        Ok(Self {
            nucleo,
            viewers: boards.iter().map(Viewer::of).collect(),
            boards,
            hb_logs,
            pool,
            plugs,
            direct: o.direct,
            leds: [false; 3],
        })
    }

    /// Virtual time, ps.
    pub fn now(&self) -> u64 {
        self.nucleo.machine.now()
    }

    /// Runs one slice: the control board, then each hashboard.
    pub fn step(&mut self, out: &mut Vec<Line>) -> Result<(), String> {
        let o = self.nucleo.run(SLICE_PS);
        let t = self.now() as f64 / PS_PER_MS as f64;
        let line = |source, text| Line { source, text };
        for l in o.lines {
            out.push(line(Source::Cb, format!("{t:>10.3} ms  [cb] {l}")));
        }
        if let Some(e) = o.event {
            return Err(format!("the control board stopped: {e:?}"));
        }
        if self.nucleo.leds != self.leds {
            self.leds = self.nucleo.leds;
            let lit: Vec<&str> = ["green", "yellow", "red"]
                .iter()
                .zip(self.leds)
                .filter(|(_, l)| *l)
                .map(|(n, _)| *n)
                .collect();
            let lit = if lit.is_empty() {
                "off".into()
            } else {
                lit.join(" ")
            };
            out.push(line(Source::Cb, format!("{t:>10.3} ms  [cb] LEDs: {lit}")));
        }
        for (b, (board, logs)) in self.boards.iter_mut().zip(&mut self.hb_logs).enumerate() {
            if let Some(e) = board.run_for(SLICE_PS) {
                return Err(format!("hashboard {b} stopped: {e:?}"));
            }
            let bytes = logs.rtt().map(|a| board.rtt_read(a, 0)).unwrap_or_default();
            for l in logs.decode(&bytes) {
                out.push(line(Source::Hb(b), format!("{t:>10.3} ms  [hb{b}] {l}")));
            }
            for l in board.usb_notes() {
                out.push(line(Source::Hb(b), format!("{t:>10.3} ms  [hb{b}] {l}")));
            }
        }
        if let Some(stats) = &self.pool {
            for l in stats.lock().unwrap().lines.drain(..) {
                out.push(line(Source::Pool, format!("{t:>10.3} ms  {l}")));
            }
        }
        Ok(())
    }

    /// Plugs hashboard `b`'s cable in, or out.
    pub fn plug(&self, b: usize, plugged: bool) {
        if let Some(p) = self.plugs.get(b) {
            p.store(plugged, Ordering::Relaxed);
        }
    }

    /// What each hashboard shows.
    pub fn views(&mut self) -> Vec<PortView> {
        self.boards
            .iter()
            .zip(&mut self.viewers)
            .zip(self.plugs.iter())
            .map(|((board, viewer), plugged)| PortView {
                board: viewer.view(board),
                name: board.name(),
                plugged: plugged.load(Ordering::Relaxed),
                address: board.usb_address(),
            })
            .collect()
    }

    /// The pool's counts, without its lines.
    pub fn pool(&self) -> Option<Stats> {
        self.pool.as_ref().map(|s| {
            let s = s.lock().unwrap();
            Stats {
                lines: Vec::new(),
                ..s.clone()
            }
        })
    }
}
