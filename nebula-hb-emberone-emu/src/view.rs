//! What a window shows of an emberOne/00, taken from the board as it runs.

use nebula_emu_common::{
    bm13xx,
    view::{HashRate, LedState},
};

use crate::emberone::{ASIC_CNT, EmberOne};

#[derive(Clone, Debug, Default)]
pub struct BoardView {
    /// The LED's colour, red, green, blue.
    pub led: Option<[u8; 3]>,
    pub vin: f64,
    pub vdd: f64,
    pub idd: f64,
    /// °C.
    pub board_temp: f64,
    pub chip_temp: f64,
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
    pub fn chips(&self) -> usize {
        ASIC_CNT
    }

    pub fn led_state(&self) -> LedState {
        LedState::of(self.led)
    }
}

/// Takes a board's view, the emulated hash rate from the hashes since the
/// last take.
#[derive(Default)]
pub struct Viewer {
    rate: HashRate,
}

impl Viewer {
    pub fn view(&mut self, board: &EmberOne) -> BoardView {
        let chain = &board.chain;
        let stats = chain.stats();
        let emulated = self.rate.update(board.chip.now(), stats.hashes);
        let (vin, vdd, idd) = board.power();
        let (board_temp, chip_temp) = board.temperatures();
        let hashing = bm13xx::hashing(chain);
        BoardView {
            led: board.led(),
            vin,
            vdd,
            idd,
            board_temp,
            chip_temp,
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
