//! What a window shows of an emberOne/00, taken from the board as it runs.

use crate::emberone::{ASIC_CNT, EmberOne};

const PS_PER_S: f64 = 1e12;

/// What the LED's colour says, as the hashboard firmware sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedState {
    Off,
    /// Blue: waiting for the control board.
    Idle,
    /// Yellow: the chain powering up and starting.
    Starting,
    /// Green.
    Hashing,
    /// Red.
    Error,
    Other,
}

impl LedState {
    pub fn of(rgb: Option<[u8; 3]>) -> Self {
        match rgb {
            None | Some([0, 0, 0]) => LedState::Off,
            Some([0, 0, _]) => LedState::Idle,
            Some([_, 0, 0]) => LedState::Error,
            Some([0, _, 0]) => LedState::Hashing,
            Some([_, _, 0]) => LedState::Starting,
            Some(_) => LedState::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LedState::Off => "off",
            LedState::Idle => "idle",
            LedState::Starting => "starting",
            LedState::Hashing => "hashing",
            LedState::Error => "error",
            LedState::Other => "",
        }
    }
}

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
    last: Option<(u64, u64)>,
    rate: f64,
}

impl Viewer {
    pub fn view(&mut self, board: &EmberOne) -> BoardView {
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
        let (board_temp, chip_temp) = board.temperatures();
        let hashing = chain.hashing();
        BoardView {
            led: board.led(),
            vin,
            vdd,
            idd,
            board_temp,
            chip_temp,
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

/// `value` with an SI prefix and `unit`: "1.23 TH/s".
pub fn si(value: f64, unit: &str) -> String {
    let prefixes = [(1e15, "P"), (1e12, "T"), (1e9, "G"), (1e6, "M"), (1e3, "k")];
    for (scale, p) in prefixes {
        if value >= scale {
            return format!("{:.2} {p}{unit}", value / scale);
        }
    }
    format!("{value:.0} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_firmware_colours_name_the_board_state() {
        assert_eq!(LedState::of(Some([0, 0, 8])), LedState::Idle);
        assert_eq!(LedState::of(Some([16, 12, 0])), LedState::Starting);
        assert_eq!(LedState::of(Some([0, 16, 0])), LedState::Hashing);
        assert_eq!(LedState::of(Some([16, 0, 0])), LedState::Error);
        assert_eq!(LedState::of(None), LedState::Off);
    }

    #[test]
    fn rates_take_an_si_prefix() {
        assert_eq!(si(1.234e12, "H/s"), "1.23 TH/s");
        assert_eq!(si(950.0, "H/s"), "950 H/s");
    }
}
