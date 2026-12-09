//! What a window shows of a NerdQAxe++, taken from the board as it runs.

use crate::nerdqaxe::{ASIC_CNT, NerdQAxe, Pins};

const PS_PER_S: f64 = 1e12;

#[derive(Clone, Debug, Default)]
pub struct BoardView {
    pub pins: Pins,
    /// The board's 12 V is on.
    pub supply: bool,
    pub vin: f64,
    pub vdd: f64,
    pub idd: f64,
    /// °C.
    pub board_temp: f64,
    /// From the first chip of the chain.
    pub die_temps: [f64; ASIC_CNT],
    pub vrm_temp: f64,
    pub fan_rpm: [f64; 2],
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
    last: Option<(u64, u64)>,
    rate: f64,
}

impl Viewer {
    pub fn view(&mut self, board: &NerdQAxe) -> BoardView {
        let now = board.chip.now();
        let chain = &board.chain;
        match self.last {
            Some((t, hashes)) if now > t => {
                let dt = (now - t) as f64 / PS_PER_S;
                if dt >= 0.5 {
                    self.rate = (chain.hashes - hashes) as f64 / dt;
                    self.last = Some((now, chain.hashes));
                }
            }
            _ => self.last = Some((now, chain.hashes)),
        }
        let (vin, vdd, idd) = board.power();
        let (board_temp, _) = board.temperatures();
        let hashing = chain.hashing();
        BoardView {
            pins: board.pins(),
            supply: board.supply,
            vin,
            vdd,
            idd,
            board_temp,
            die_temps: board.die_temperatures(),
            vrm_temp: board.vrm_temperature(),
            fan_rpm: board.fan_rpm(),
            hashing,
            freq_mhz: chain.frequency_mhz(),
            nominal: if hashing { chain.hashrate() } else { 0.0 },
            jobs: chain.jobs_received,
            hashes: chain.hashes,
            nonces: chain.nonces_found,
            emulated: self.rate,
            stopped: None,
        }
    }
}
