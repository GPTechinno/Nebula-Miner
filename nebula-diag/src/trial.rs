//! One setting tried: how long to wait before measuring, how long to measure,
//! and what comes of it. The board moves its chips to the setting first, then
//! calls [`Trial::tick`] about every second with what it reads, and gives the
//! chips' counters when asked for them.

use heapless::Vec;
use nebula_hicd::{Job, Point};

use crate::{
    Counts, Order, Verdict,
    judge::{judge, window_s},
    search::Kind,
};

/// The most chips of a hashboard.
pub const MAX_CHIPS: usize = 16;

/// How long the chips run at a setting before it is judged, ms.
const PROBE_SETTLE_MS: u64 = 3_000;
/// Before a point is measured: at least the first, then until the hottest die
/// keeps within `STEADY` over `STEADY_MS`, or until the last.
const MEASURE_SETTLE_MS: u64 = 20_000;
const MEASURE_SETTLE_MOST_MS: u64 = 120_000;
const STEADY_MS: u64 = 10_000;
const STEADY: i16 = 50;
/// The counts a chip gives in a window, and the window's bounds, s.
const PROBE_COUNTS: f32 = 600.0;
const PROBE_S: (f32, f32) = (5.0, 30.0);
const MEASURE_COUNTS: f32 = 3_000.0;
const MEASURE_S: (f32, f32) = (30.0, 60.0);
/// How many readings over a limit in a row end the diagnosis.
const OVER_READS: u8 = 3;
/// How often the chips get a new [`test_job`].
pub const JOB_PERIOD_MS: u64 = 5_000;

/// The board's chips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chips {
    /// The hash domains with a counter of their own.
    pub domains: usize,
    /// What a chip hashes, GH/s per MHz: its small cores / 1000.
    pub ghs_per_mhz: f32,
}

/// What the board reads while its chips run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sample {
    pub power_mw: u32,
    /// The hottest die, °C/100.
    pub die_temp: Option<i16>,
    pub fan_pct: u8,
    /// Over one of the board's own limits.
    pub over: bool,
}

/// What came of a trial.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outcome {
    pub verdict: Verdict,
    /// What the board did at the setting, whatever the verdict.
    pub point: Point,
}

/// What the board has to do next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Next {
    Wait,
    /// Read the chips' counters, for [`Trial::counts`].
    ReadCounts,
    Done(Outcome),
}

type Readings = Vec<Option<Counts>, MAX_CHIPS>;

#[derive(Debug, Clone)]
pub struct Trial {
    order: Order,
    chips: Chips,
    power_max_mw: u32,
    start_ms: u64,
    /// Once settled, when the counters were first read, and what they told.
    window: Option<(u64, Readings)>,
    /// Where the hottest die was at the start of the steady stretch.
    steady: Option<(u64, i16)>,
    over: u8,
    power_sum: u64,
    samples: u32,
    last: Sample,
}

impl Trial {
    /// The chips are at the order's setting since `now_ms`.
    pub fn new(order: Order, chips: Chips, power_max_mw: u32, now_ms: u64) -> Self {
        Self {
            order,
            chips,
            power_max_mw,
            start_ms: now_ms,
            window: None,
            steady: None,
            over: 0,
            power_sum: 0,
            samples: 0,
            last: Sample::default(),
        }
    }

    fn chip_ghs(&self) -> f32 {
        self.chips.ghs_per_mhz * f32::from(self.order.setting.freq_mhz)
    }

    fn window_ms(&self) -> u64 {
        let (counts, (least, most)) = match self.order.kind {
            Kind::Probe => (PROBE_COUNTS, PROBE_S),
            Kind::Measure => (MEASURE_COUNTS, MEASURE_S),
        };
        (window_s(self.chip_ghs(), counts).clamp(least, most) * 1000.0) as u64
    }

    fn settled(&mut self, now_ms: u64, die: Option<i16>) -> bool {
        let since = now_ms.saturating_sub(self.start_ms);
        if self.order.kind == Kind::Probe {
            return since >= PROBE_SETTLE_MS;
        }
        let steady = match (self.steady, die) {
            (Some((at, t)), Some(die)) if die.abs_diff(t) <= STEADY as u16 => {
                now_ms.saturating_sub(at) >= STEADY_MS
            }
            (_, Some(die)) => {
                self.steady = Some((now_ms, die));
                false
            }
            // no reading to go by
            (_, None) => false,
        };
        since >= MEASURE_SETTLE_MOST_MS || (since >= MEASURE_SETTLE_MS && steady)
    }

    fn done(&self, verdict: Verdict, hashrate_ghs: f32, errors_ppm: u32) -> Next {
        Next::Done(Outcome {
            verdict,
            point: Point {
                setting: self.order.setting,
                power_mw: match self.samples {
                    0 => self.last.power_mw,
                    n => (self.power_sum / u64::from(n)) as u32,
                },
                hashrate_ghs: hashrate_ghs as u32,
                die_temp: self.last.die_temp.unwrap_or(0),
                fan_pct: self.last.fan_pct,
                errors_ppm,
            },
        })
    }

    pub fn tick(&mut self, now_ms: u64, sample: Sample) -> Next {
        self.last = sample;
        self.over = if sample.over || sample.power_mw > self.power_max_mw {
            self.over + 1
        } else {
            0
        };
        if self.over >= OVER_READS {
            return self.done(Verdict::Limit, 0.0, 0);
        }
        let read = match self.window {
            None => self.settled(now_ms, sample.die_temp),
            Some((from_ms, _)) => {
                self.power_sum += u64::from(sample.power_mw);
                self.samples += 1;
                now_ms >= from_ms + self.window_ms()
            }
        };
        if read { Next::ReadCounts } else { Next::Wait }
    }

    /// The chips' counters, read at `now_ms` in the same order each time;
    /// `None` for a chip that did not answer.
    pub fn counts(&mut self, now_ms: u64, chips: &[Option<Counts>]) -> Next {
        if chips.iter().any(Option::is_none) {
            return self.done(Verdict::Dead, 0.0, 0);
        }
        let Some((from_ms, before)) = &self.window else {
            self.window = Some((now_ms, chips.iter().take(MAX_CHIPS).copied().collect()));
            return Next::Wait;
        };
        let rose: Readings = chips
            .iter()
            .zip(before)
            .map(|(now, before)| Some((*now)?.since(&(*before)?)))
            .collect();
        let seconds = now_ms.saturating_sub(*from_ms) as f32 / 1000.0;
        let j = judge(&rose, self.chips.domains, self.chip_ghs(), seconds, 0);
        self.done(j.verdict, j.hashrate_ghs, j.errors_ppm)
    }
}

/// Work for chips that have none from a pool, the `n`th since the board
/// started: `seed` tells the boards apart.
pub fn test_job(seed: u64, n: u32) -> Job {
    let mut merkle_root = [0x5A; 32];
    merkle_root[..8].copy_from_slice(&seed.to_le_bytes());
    merkle_root[28..].copy_from_slice(&n.to_le_bytes());
    let mut prev_hash = [0; 32];
    prev_hash[..4].copy_from_slice(&n.wrapping_mul(0x9E37_79B9).to_le_bytes());
    Job {
        id: n,
        clean: true,
        version: 0x2000_0000,
        prev_hash,
        merkle_root,
        nbits: 0x1D00_FFFF,
        ntime: 0x6000_0000u32.wrapping_add(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nebula_hicd::Setting;

    const CHIPS: Chips = Chips {
        domains: 4,
        ghs_per_mhz: 2.04,
    };

    fn order(kind: Kind, freq_mhz: u16) -> Order {
        Order {
            kind,
            setting: Setting {
                vdd_mv: 1000,
                freq_mhz,
                die_target: 70_00,
            },
            bring_up: false,
        }
    }

    /// Chips whose counters rise by `share` of what they should, read once a
    /// second; how long the trial took, and its outcome.
    fn run(order: Order, share: f32, sample: impl Fn(u64) -> Sample) -> (u64, Outcome) {
        let mut trial = Trial::new(order, CHIPS, 80_000, 1_000);
        let ghs = CHIPS.ghs_per_mhz * f32::from(order.setting.freq_mhz) * share;
        for s in 1..1_000u64 {
            let now = 1_000 + s * 1_000;
            let mut next = trial.tick(now, sample(s));
            if next == Next::ReadCounts {
                let all = crate::judge::expected(ghs, s as f32) as u32;
                let counts = Counts {
                    domains: [all / 4; 4],
                    valid: all,
                    errors: 0,
                };
                next = trial.counts(now, &[Some(counts); 4]);
            }
            if let Next::Done(outcome) = next {
                return (s, outcome);
            }
        }
        panic!("the trial does not end");
    }

    fn steady(power_mw: u32) -> impl Fn(u64) -> Sample {
        move |_| Sample {
            power_mw,
            die_temp: Some(60_00),
            fan_pct: 30,
            over: false,
        }
    }

    #[test]
    fn a_probe_lasts_as_long_as_its_counts() {
        let (s, o) = run(order(Kind::Probe, 600), 1.0, steady(50_000));
        assert_eq!((s, o.verdict), (8, Verdict::Good));
        // 47 counts a second: 12.6 s for 600
        let (s, o) = run(order(Kind::Probe, 100), 1.0, steady(10_000));
        assert_eq!((s, o.verdict), (16, Verdict::Good));
        let (_, o) = run(order(Kind::Probe, 600), 0.7, steady(50_000));
        assert_eq!(o.verdict, Verdict::Weak);
        let (_, o) = run(order(Kind::Probe, 600), 0.1, steady(50_000));
        assert_eq!(o.verdict, Verdict::Dead);
    }

    #[test]
    fn a_point_waits_for_the_dies() {
        let (s, o) = run(order(Kind::Measure, 500), 1.0, steady(45_000));
        assert_eq!((s, o.verdict), (50, Verdict::Good));
        assert_eq!((o.point.power_mw, o.point.die_temp), (45_000, 60_00));
        assert!((4_060..4_090).contains(&o.point.hashrate_ghs), "{o:?}");
        // warming up by 0.2 °C a second for 60 s
        let warming = |s: u64| Sample {
            power_mw: 45_000,
            die_temp: Some(50_00 + 20 * s.min(60) as i16),
            ..Default::default()
        };
        let (s, _) = run(order(Kind::Measure, 500), 1.0, warming);
        assert!((95..105).contains(&s), "{s} s");
        // without a die's temperature, the longest
        let (s, _) = run(order(Kind::Measure, 500), 1.0, |_| Sample::default());
        assert_eq!(s, 150);
    }

    #[test]
    fn three_readings_over_a_limit_end_it() {
        let (s, o) = run(order(Kind::Measure, 600), 1.0, steady(80_001));
        assert_eq!((s, o.verdict), (3, Verdict::Limit));
        let blip = |s: u64| Sample {
            over: !s.is_multiple_of(3),
            die_temp: Some(60_00),
            ..Default::default()
        };
        let (_, o) = run(order(Kind::Measure, 600), 1.0, blip);
        assert_eq!(o.verdict, Verdict::Good);
    }

    #[test]
    fn a_silent_chip_is_dead() {
        let mut trial = Trial::new(order(Kind::Probe, 600), CHIPS, 80_000, 0);
        let some = Some(Counts::default());
        assert!(matches!(
            trial.counts(5_000, &[some, None, some, some]),
            Next::Done(Outcome {
                verdict: Verdict::Dead,
                ..
            })
        ));
    }

    #[test]
    fn the_test_jobs_differ() {
        assert_ne!(test_job(1, 1).merkle_root, test_job(1, 2).merkle_root);
        assert_ne!(test_job(1, 1).merkle_root, test_job(2, 1).merkle_root);
    }
}
