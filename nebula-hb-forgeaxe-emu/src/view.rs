//! What a window shows of a Forge Axe, taken from the board as it runs.

use nebula_hb_emberone_emu::view::LedState;

use crate::forgeaxe::{ASIC_CNT, ForgeAxe, Leds};

const PS_PER_S: f64 = 1e12;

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
    last: Option<(u64, u64)>,
    rate: f64,
}

impl Viewer {
    pub fn view(&mut self, board: &ForgeAxe) -> BoardView {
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
