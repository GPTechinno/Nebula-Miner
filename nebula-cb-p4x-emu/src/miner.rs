//! The whole miner: the CoreP4X and the hashboards on its USB-C host port,
//! run in turn by slices of virtual time; what each logged, the test pool's
//! lines, and what the window shows of the hashboards.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use nebula_hb_emberone_emu::{
    emberone::EmberOne,
    logs::Logs,
    view::{BoardView, Viewer},
};
use nebula_test_pool::Stats;
use nebula_usb_hub::{Bus, Direct, Hub, Plugs, Rp2040Port, plugs};
use rp2040_rax::rom_image;

use crate::{Options, corep4x::CoreP4x};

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
    pub board: BoardView,
    pub plugged: bool,
    /// Its USB address, 0 before the control board gives it one.
    pub address: u8,
}

pub struct Miner {
    pub board: CoreP4x,
    /// The hashboards on the USB-C host port.
    pub boards: Vec<EmberOne>,
    hb_logs: Vec<Logs>,
    viewers: Vec<Viewer>,
    pool: Option<Arc<Mutex<Stats>>>,
    pub plugs: Plugs,
    /// The board is on the port, without a hub.
    pub direct: bool,
}

impl Miner {
    /// The miner of `o`, its control board on `pool`.
    pub fn new(o: &Options, pool: Option<Arc<Mutex<Stats>>>) -> Result<Self, String> {
        let read = |path: &str| std::fs::read(path).map_err(|e| format!("{path}: {e}"));
        let cb_elf = read(&o.cb)?;
        let rom = read(&o.rom)?;
        let mut board = CoreP4x::new(rom, &cb_elf)?;
        board.unmodelled = o.unmodelled;
        board.trace_net = o.trace_net;
        let mut boards = Vec::new();
        let mut hb_logs = Vec::new();
        if let Some(hb) = &o.hb {
            let hb_elf = read(hb)?;
            let hb_rom = rom_image(&read(&o.hb_rom)?)?;
            for b in 0..o.boards {
                let mut emberone =
                    EmberOne::new(hb_rom.clone(), &hb_elf, 0xE661_3852_832A_4F00 + b as u64)?;
                emberone.chip.set_fast(o.fast);
                emberone.chain.easy_bits = o.easy_bits;
                emberone.chain.hash_budget = o.budget;
                emberone.chip.periph().usb.external_host = true;
                boards.push(emberone);
                hb_logs.push(Logs::new(&hb_elf)?);
            }
        }
        let plugs = plugs(boards.len());
        let devices: Vec<Rp2040Port> = boards
            .iter()
            .map(|b| Rp2040Port(b.chip.periph_handle()))
            .collect();
        let vbus: Arc<AtomicBool> = board.usb_c_5v.clone();
        if o.direct {
            if let Some(device) = devices.into_iter().next() {
                board.plug_usb_c(Box::new(Direct {
                    device,
                    vbus,
                    plugs: plugs.clone(),
                }));
            }
        } else if !devices.is_empty() {
            let hub = Hub::new(devices, vbus, plugs.clone());
            board.hub_notes = Some(hub.notes.clone());
            let hub: Box<dyn Bus> = Box::new(hub);
            board.plug_usb_c(hub);
        }
        Ok(Self {
            board,
            viewers: boards.iter().map(|_| Viewer::default()).collect(),
            boards,
            hb_logs,
            pool,
            plugs,
            direct: o.direct,
        })
    }

    /// Virtual time, ps.
    pub fn now(&self) -> u64 {
        self.board.now()
    }

    /// Runs one slice: the control board, then each hashboard.
    pub fn step(&mut self, out: &mut Vec<Line>) -> Result<(), String> {
        let o = self.board.run(SLICE_PS);
        let t = self.now() as f64 / PS_PER_MS as f64;
        let line = |source, text| Line { source, text };
        for l in o.lines {
            out.push(line(Source::Cb, format!("{t:>10.3} ms  [cb] {l}")));
        }
        if let Some(e) = o.event {
            return Err(format!("the control board stopped: {e:?}"));
        }
        for (b, (board, logs)) in self.boards.iter_mut().zip(&mut self.hb_logs).enumerate() {
            if let Some(e) = board.run_for(SLICE_PS) {
                return Err(format!("hashboard {b} stopped: {e:?}"));
            }
            let bytes = logs
                .rtt()
                .map(|a| board.chip.rtt_read(a, 0))
                .unwrap_or_default();
            for l in logs.decode(&bytes) {
                out.push(line(Source::Hb(b), format!("{t:>10.3} ms  [hb{b}] {l}")));
            }
            for l in board.chip.periph().usb.take_notes() {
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
                plugged: plugged.load(Ordering::Relaxed),
                address: board.chip.periph().usb.dev.address(),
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
