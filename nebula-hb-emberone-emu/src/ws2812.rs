//! An SK6812 (WS2812 protocol) on one pin: 24 bits a colour, green, red,
//! blue, most significant bit first, each bit a high pulse (long for a 1,
//! short for a 0); a low line of 50 µs or more ends the frame.

/// A high pulse longer than this is a 1, ps.
const ONE_HIGH: u64 = 550_000;
/// A low line this long starts a new frame, ps.
const RESET_LOW: u64 = 50_000_000;

#[derive(Default)]
pub struct Ws2812 {
    level: bool,
    /// When the line last went high, low.
    rose: u64,
    fell: u64,
    bits: u32,
    count: u8,
    /// The colour the LED shows, red, green, blue.
    pub rgb: Option<[u8; 3]>,
}

impl Ws2812 {
    /// The line is at `level` from `t`, ps.
    pub fn edge(&mut self, t: u64, level: bool) {
        if level == self.level {
            return;
        }
        self.level = level;
        if level {
            if t.saturating_sub(self.fell) >= RESET_LOW {
                self.bits = 0;
                self.count = 0;
            }
            self.rose = t;
            return;
        }
        self.fell = t;
        self.bits = self.bits << 1 | u32::from(t - self.rose > ONE_HIGH);
        self.count += 1;
        if self.count == 24 {
            let [_, g, r, b] = self.bits.to_be_bytes();
            self.rgb = Some([r, g, b]);
            self.bits = 0;
            self.count = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NS: u64 = 1000;

    /// The pulses of `grb` from `t`, 1.25 µs a bit, as embassy-rp's PIO program
    /// sends them (875 ns high for a 1, 250 ns for a 0).
    fn send(led: &mut Ws2812, mut t: u64, grb: u32) -> u64 {
        for i in (0..24).rev() {
            let high = if grb >> i & 1 != 0 { 875 } else { 250 };
            led.edge(t, true);
            led.edge(t + high * NS, false);
            t += 1250 * NS;
        }
        t
    }

    #[test]
    fn a_frame_of_24_bits_is_a_colour_in_green_red_blue_order() {
        let mut led = Ws2812::default();
        let t = send(&mut led, 100 * NS, 0x10_0c_00);
        assert_eq!(led.rgb, Some([0x0c, 0x10, 0x00]));
        // after the reset gap, the next frame
        send(&mut led, t + 80_000 * NS, 0x00_00_08);
        assert_eq!(led.rgb, Some([0, 0, 8]));
    }

    #[test]
    fn a_frame_cut_short_starts_again_after_the_gap() {
        let mut led = Ws2812::default();
        led.edge(0, true);
        led.edge(875 * NS, false);
        send(&mut led, 100_000 * NS, 0x00_10_00);
        assert_eq!(led.rgb, Some([0x10, 0, 0]));
    }
}
