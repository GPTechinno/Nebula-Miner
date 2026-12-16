//! What a window shows of a Forge Axe, taken from the board as it runs.

use nebula_emu_common::{
    bm13xx,
    view::{HashRate, LedState},
};

use crate::forgeaxe::{ASIC_CNT, ForgeAxe, Leds};

#[derive(Clone, Debug, Default)]
pub struct BoardView {
    /// The ring's colour, red, green, blue.
    pub ring: Option<[u8; 3]>,
    pub leds: Leds,
    pub vin: f64,
    pub vdd: f64,
    pub idd: f64,
    /// °C.
    pub board_temp: f64,
    pub die_temps: [f64; ASIC_CNT],
    pub fan_rpm: [f64; 2],
    /// The supervisor has had its heartbeat lately.
    pub heartbeat: bool,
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
    pub fn ring_state(&self) -> LedState {
        LedState::of(self.ring)
    }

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
    pub fn view(&mut self, board: &ForgeAxe) -> BoardView {
        let chain = &board.chain;
        let stats = chain.stats();
        let emulated = self.rate.update(board.chip.now(), stats.hashes);
        let (vin, vdd, idd) = board.power();
        let (board_temp, _) = board.temperatures();
        let hashing = bm13xx::hashing(chain);
        BoardView {
            ring: board.ring(),
            leds: board.leds(),
            vin,
            vdd,
            idd,
            board_temp,
            die_temps: board.die_temperatures(),
            fan_rpm: board.fan_rpm(),
            heartbeat: board.heartbeat(),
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
