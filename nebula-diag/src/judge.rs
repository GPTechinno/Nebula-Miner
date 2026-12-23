//! What the chips' hash counters say of a setting.
//!
//! A chip counts the hashes that meet difficulty 1, one in 2^32: those of each
//! hash domain, right or wrong, then the right ones and the wrong ones of all
//! of them. Too low a supply first makes hashes wrong, then a domain stops, or
//! counts without end, until the chip is reset.

use libm::sqrtf;

/// The hashes one count stands for.
pub const HASHES_PER_COUNT: f32 = 4_294_967_296.0;
/// The most hash domains of a chip.
pub const MAX_DOMAINS: usize = 4;

/// The least share of their hashes the chips get right and the most they get
/// wrong, beyond the counts' own spread.
const LEAST_VALID: f32 = 0.95;
const MOST_ERRORS: f32 = 0.02;
/// The share of its hashes under which a domain has stopped, and over which
/// it only counts.
const LEAST_DOMAIN: f32 = 0.5;
const MOST_DOMAIN: f32 = 1.5;
/// How many standard deviations a count may be off.
const SPREAD: f32 = 3.0;
/// A count expected under this tells nothing.
const LEAST_EXPECTED: f32 = 16.0;

/// A chip's counters, or how much they rose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub domains: [u32; MAX_DOMAINS],
    pub valid: u32,
    pub errors: u32,
}

impl Counts {
    /// How much the counters rose since `before`.
    pub fn since(&self, before: &Counts) -> Counts {
        let mut domains = self.domains;
        for (d, b) in domains.iter_mut().zip(before.domains) {
            *d = d.wrapping_sub(b);
        }
        Counts {
            domains,
            valid: self.valid.wrapping_sub(before.valid),
            errors: self.errors.wrapping_sub(before.errors),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// The chips hold the setting.
    Good,
    /// They make errors, or fewer hashes than they should: more supply mends
    /// it.
    Weak,
    /// A domain or a chip stopped: only a reset brings it back.
    Dead,
    /// The setting takes the board over a limit.
    Limit,
}

/// What the chips did over a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Judged {
    pub verdict: Verdict,
    /// Valid hashes, GH/s.
    pub hashrate_ghs: f32,
    pub errors_ppm: u32,
}

/// The counts to expect from a chip of `chip_ghs` over `seconds`.
pub fn expected(chip_ghs: f32, seconds: f32) -> f32 {
    chip_ghs * 1e9 * seconds / HASHES_PER_COUNT
}

/// How long a chip of `chip_ghs` takes to `counts`, s.
pub fn window_s(chip_ghs: f32, counts: f32) -> f32 {
    counts * HASHES_PER_COUNT / (chip_ghs.max(1.0) * 1e9)
}

/// Whether a domain of the chip stopped, or runs away.
fn lost(counts: &Counts, domains: usize, expected: f32) -> bool {
    let share = expected / domains as f32;
    let most = share * MOST_DOMAIN + SPREAD * sqrtf(share);
    share >= LEAST_EXPECTED
        && counts.domains[..domains]
            .iter()
            .any(|&d| !(share * LEAST_DOMAIN..=most).contains(&(d as f32)))
}

/// Judges chips of `chip_ghs` each, with `domains` hash domains, by how much
/// their counters rose over `seconds` (`None`: the chip did not answer), when
/// `wrong_ppm` of their hashes are known to be wrong. One domain lost decides;
/// errors count over all the chips, which differ.
pub fn judge(
    chips: &[Option<Counts>],
    domains: usize,
    chip_ghs: f32,
    seconds: f32,
    wrong_ppm: u32,
) -> Judged {
    let wrong = wrong_ppm as f32 / 1e6;
    let domains = domains.clamp(1, MAX_DOMAINS);
    let expected = expected(chip_ghs, seconds);
    let mut dead = false;
    let (mut valid, mut errors) = (0u64, 0u64);
    for counts in chips {
        let Some(c) = counts else {
            dead = true;
            continue;
        };
        valid += u64::from(c.valid);
        errors += u64::from(c.errors);
        dead |= lost(c, domains, expected);
    }
    let all = expected * chips.len() as f32;
    let least = all * (LEAST_VALID - wrong) - SPREAD * sqrtf(all);
    let known = (valid + errors) as f32 * (MOST_ERRORS + wrong);
    let most = known + SPREAD * sqrtf(known);
    let verdict = if dead {
        Verdict::Dead
    } else if expected >= LEAST_EXPECTED * domains as f32
        && ((valid as f32) < least || errors as f32 > most)
    {
        Verdict::Weak
    } else {
        Verdict::Good
    };
    Judged {
        verdict,
        hashrate_ghs: valid as f32 * (HASHES_PER_COUNT / 1e9) / seconds.max(1e-3),
        errors_ppm: (errors * 1_000_000 / (valid + errors).max(1)) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chip at 600 MHz: 2040 small cores.
    const GHS: f32 = 1224.0;

    fn counts(domains: [u32; 4], errors: u32) -> Option<Counts> {
        Some(Counts {
            domains,
            valid: domains.iter().sum::<u32>() - errors,
            errors,
        })
    }

    #[test]
    fn healthy_chips_hold() {
        // 10 s: 2850 counts a chip, 712 a domain
        assert_eq!(expected(GHS, 10.0) as u32, 2849);
        let chips = [counts([712, 690, 735, 700], 3); 4];
        let j = judge(&chips, 4, GHS, 10.0, 0);
        assert_eq!(j.verdict, Verdict::Good);
        assert!((4800.0..4900.0).contains(&j.hashrate_ghs), "{j:?}");
        assert_eq!(j.errors_ppm, 1057);
    }

    #[test]
    fn errors_count_over_all_the_chips_and_a_lost_domain_alone() {
        let good = counts([712, 690, 735, 700], 0);
        // 20 % wrong in one of four: 5 % of all
        let wrong = counts([712, 690, 735, 700], 570);
        let j = judge(&[good, wrong, good, good], 4, GHS, 10.0, 0);
        assert_eq!(j.verdict, Verdict::Weak);
        // unless that many are known to be, and no more
        let known = |ppm| judge(&[good, wrong, good, good], 4, GHS, 10.0, ppm).verdict;
        assert_eq!(known(50_000), Verdict::Good);
        assert_eq!(known(10_000), Verdict::Weak);
        // every domain slow
        let slow = counts([600, 610, 590, 605], 0);
        let j = judge(&[slow; 4], 4, GHS, 10.0, 0);
        assert_eq!(j.verdict, Verdict::Weak);
        // a domain stopped, or running away, in a chip otherwise right
        for d in [0, 9_000] {
            let lost = counts([712, 690, d, 700], 0);
            let j = judge(&[good, wrong, lost, good], 4, GHS, 10.0, 0);
            assert_eq!(j.verdict, Verdict::Dead);
        }
        // a silent chip
        let j = judge(&[good, None, good, good], 4, GHS, 10.0, 0);
        assert_eq!(j.verdict, Verdict::Dead);
    }

    #[test]
    fn a_short_window_spreads() {
        // 100 MHz over 5 s: 237 counts, 200 of them within the spread
        let ghs = GHS / 6.0;
        let few = counts([50, 48, 52, 50], 1);
        assert_eq!(judge(&[few], 4, ghs, 5.0, 0).verdict, Verdict::Good);
        assert!((window_s(ghs, 1400.0) - 29.5).abs() < 0.1);
    }

    #[test]
    fn counters_wrap() {
        let before = Counts {
            domains: [u32::MAX, 0, 5, 10],
            valid: u32::MAX - 1,
            errors: 7,
        };
        let after = Counts {
            domains: [1, 2, 7, 12],
            valid: 6,
            errors: 8,
        };
        let rose = after.since(&before);
        assert_eq!((rose.domains, rose.valid, rose.errors), ([2; 4], 8, 1));
    }
}
