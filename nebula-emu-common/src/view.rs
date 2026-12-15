//! What the windows show of a board, whatever the board: its LED's meaning,
//! the rate its emulated chips hash at, figures with an SI prefix.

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

/// The hashes a chain's emulated chips tried per second of virtual time,
/// from the hashes since the last measurement at least half a second ago.
#[derive(Default)]
pub struct HashRate {
    last: Option<(u64, u64)>,
    rate: f64,
}

impl HashRate {
    /// The rate, with `hashes` tried by the board's time `now`, ps.
    pub fn update(&mut self, now: u64, hashes: u64) -> f64 {
        match self.last {
            Some((t, before)) if now > t => {
                let dt = (now - t) as f64 / PS_PER_S;
                if dt >= 0.5 {
                    self.rate = (hashes - before) as f64 / dt;
                    self.last = Some((now, hashes));
                }
            }
            _ => self.last = Some((now, hashes)),
        }
        self.rate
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

    #[test]
    fn the_rate_waits_half_a_second() {
        let mut rate = HashRate::default();
        assert_eq!(rate.update(0, 0), 0.0);
        assert_eq!(rate.update(PS_PER_S as u64 / 4, 1000), 0.0);
        assert_eq!(rate.update(PS_PER_S as u64, 4000), 4000.0);
        assert_eq!(rate.update(PS_PER_S as u64 * 2, 6000), 2000.0);
    }
}
