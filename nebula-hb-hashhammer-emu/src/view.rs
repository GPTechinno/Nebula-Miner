//! What a window shows of a HashHammer, taken from the board as it runs.

use nebula_emu_common::{bm13xx, view::HashRate};

use crate::hashhammer::{HashHammer, Model, Pins};

#[derive(Clone, Debug, Default)]
pub struct BoardView {
    pub model: Model,
    pub pins: Pins,
    /// The board's 12 V is on.
    pub supply: bool,
    pub vin: f64,
    pub vdd: f64,
    pub idd: f64,
    /// °C.
    pub board_temp: f64,
    pub die_temps: Vec<f64>,
    pub vrm_temp: f64,
    pub fan_rpm: f64,
    /// The chips hash a job.
    pub hashing: bool,
    pub freq_mhz: f64,
    /// What the chain would hash at its frequency, hashes per second.
    pub nominal: f64,
    pub jobs: u64,
    pub hashes: u64,
    pub nonces: u64,
    /// Hashes the emulated chips tried per second of virtual time, lately.
    pub emulated: f64,
    /// Why the board stopped.
    pub stopped: Option<String>,
}

impl BoardView {
    pub fn hottest_die(&self) -> f64 {
        self.die_temps.iter().copied().fold(f64::MIN, f64::max)
    }
}

/// Takes a board's view, the emulated hash rate from the hashes since the
/// last take.
#[derive(Default)]
pub struct Viewer {
    rate: HashRate,
}

impl Viewer {
    pub fn view(&mut self, board: &HashHammer) -> BoardView {
        let chain = &board.chain;
        let stats = chain.stats();
        let emulated = self.rate.update(board.chip.now(), stats.hashes);
        let (vin, vdd, idd) = board.power();
        let (board_temp, _) = board.temperatures();
        let hashing = bm13xx::hashing(chain);
        BoardView {
            model: board.model(),
            pins: board.pins(),
            supply: board.supply,
            vin,
            vdd,
            idd,
            board_temp,
            die_temps: board.die_temperatures().to_vec(),
            vrm_temp: board.vrm_temperature(),
            fan_rpm: board.fan_rpm(),
            hashing,
            freq_mhz: bm13xx::frequency_mhz(chain),
            nominal: if hashing {
                bm13xx::hashrate(chain)
            } else {
                0.0
            },
            jobs: stats.jobs,
            hashes: stats.hashes,
            nonces: stats.nonces,
            emulated,
            stopped: None,
        }
    }
}
