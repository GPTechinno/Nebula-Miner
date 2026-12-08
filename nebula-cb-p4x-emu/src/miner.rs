//! The whole miner: the CoreP4X and the hashboards on its USB-C host port,
//! run in turn by slices of virtual time; what each logged.

use nebula_hb_emberone_emu::{emberone::EmberOne, logs::Logs};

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
}

pub struct Line {
    pub source: Source,
    pub text: String,
}

pub struct Miner {
    pub board: CoreP4x,
    /// The hashboards on the USB-C host port.
    pub boards: Vec<EmberOne>,
    hb_logs: Vec<Logs>,
}

impl Miner {
    /// The miner of `o`.
    pub fn new(o: &Options) -> Result<Self, String> {
        let read = |path: &str| std::fs::read(path).map_err(|e| format!("{path}: {e}"));
        let cb_elf = read(&o.cb)?;
        let rom = read(&o.rom)?;
        let mut board = CoreP4x::new(rom, &cb_elf)?;
        board.unmodelled = o.unmodelled;
        // TODO(usb host): `o.boards` emberOne/00 running `o.hb` (rp2040-rax's
        // B2 boot ROM, an external host on each, `o.easy_bits` and
        // `o.budget` on their chains), on a hub's ports or alone on the
        // port (`o.direct`).
        Ok(Self {
            board,
            boards: Vec::new(),
            hb_logs: Vec::new(),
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
        // TODO(ethernet): the test pool's lines, a source of their own.
        Ok(())
    }
}
