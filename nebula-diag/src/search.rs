//! Which setting to try next.
//!
//! At each frequency the search looks for the supply that makes the most right
//! hashes for a joule. A lower one takes less power until the chips make so
//! many errors that it no longer pays, then a hash domain stops, which only a
//! reset brings back: the best supply is close over both, with a few hashes in
//! a hundred wrong. The point is measured with a margin of supply over it.
//!
//! The first frequency, one the chips hold well, is tried from the supply they
//! are set up at down by large steps, then around the best by small ones. Then
//! the frequencies over it, each from a little over the supply of the one
//! before, up to the highest frequency or the first limit met (power, current,
//! temperature), since everything after it takes more. Then the frequencies
//! under the first, each from the supply of the one above, until one no longer
//! takes less. A frequency too low for the chips makes errors whatever the
//! supply: a point all the same, for the lower powers.

use nebula_hicd::{DiagConfig, DiagError, Envelope, Point, Setting};

use crate::{MAX_POINTS, Verdict};

/// What a diagnosis covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub freq_min_mhz: u16,
    pub freq_max_mhz: u16,
    pub freq_step_mhz: u16,
    /// Where the search starts.
    pub freq_first_mhz: u16,
    pub vdd_min_mv: u16,
    pub vdd_max_mv: u16,
    /// The supply the chips are set up at, which the first frequency holds.
    pub vdd_start_mv: u16,
    /// The small step, up, and the large one, down.
    pub vdd_step_mv: u16,
    pub vdd_drop_mv: u16,
    /// Added to the best supply found.
    pub vdd_margin_mv: u16,
    pub power_max_mw: u32,
    pub die_target: i16,
}

/// How a board searches, beside its [`Envelope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Steps {
    pub freq_mhz: u16,
    pub freq_first_mhz: u16,
    pub vdd_start_mv: u16,
    pub vdd_step_mv: u16,
    pub vdd_drop_mv: u16,
    pub vdd_margin_mv: u16,
    /// The fan's target unless asked, and the highest one, °C/100.
    pub die_target: i16,
    pub die_target_max: i16,
}

impl Plan {
    /// The envelope narrowed by `config`, which cannot widen it.
    pub fn new(envelope: &Envelope, steps: &Steps, config: &DiagConfig) -> Result<Self, DiagError> {
        let within = |asked: Option<u16>, own: u16| {
            asked
                .unwrap_or(own)
                .clamp(envelope.freq_min_mhz, envelope.freq_max_mhz)
        };
        let mut plan = Self {
            freq_min_mhz: within(config.freq_min_mhz, envelope.freq_min_mhz),
            freq_max_mhz: within(config.freq_max_mhz, envelope.freq_max_mhz),
            freq_step_mhz: steps.freq_mhz,
            freq_first_mhz: steps.freq_first_mhz,
            vdd_min_mv: envelope.vdd_min_mv,
            vdd_max_mv: envelope.vdd_max_mv,
            vdd_start_mv: steps.vdd_start_mv,
            vdd_step_mv: steps.vdd_step_mv,
            vdd_drop_mv: steps.vdd_drop_mv,
            vdd_margin_mv: steps.vdd_margin_mv,
            power_max_mw: config
                .power_max_mw
                .unwrap_or(envelope.power_max_mw)
                .min(envelope.power_max_mw),
            die_target: config
                .die_target
                .unwrap_or(steps.die_target)
                .min(steps.die_target_max),
        };
        if plan.freq_min_mhz > plan.freq_max_mhz || plan.power_max_mw == 0 {
            return Err(DiagError::Range);
        }
        plan.freq_first_mhz = plan
            .freq_first_mhz
            .clamp(plan.freq_min_mhz, plan.freq_max_mhz);
        Ok(plan)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Whether the chips hold the setting.
    Probe,
    /// What they do at it: a point of the curve.
    Measure,
}

/// A setting to try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub kind: Kind,
    pub setting: Setting,
    /// The chips have to be reset and set up first: a hash domain that
    /// stopped does not come back with the supply.
    pub bring_up: bool,
}

/// Which way the frequency goes, from the first one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Walk {
    Rise,
    Fall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Down by large steps, at the first frequency.
    Coarse,
    /// Down by small steps, from the best supply known or expected.
    Down,
    /// Up by small steps, nothing under being better.
    Up,
    /// The point over the best supply.
    Point,
    Over,
}

/// So many supplies in a row no better than the best, going down, before it
/// is the best: two can differ by less than their counts' spread.
const WORSE: u8 = 2;
/// One this much worse settles it.
const FAR_WORSE: f32 = 0.97;
/// The best supply of a frequency is expected so many small steps over the
/// one of the frequency under it, and is at most so many over the one above.
const RISE_STEPS: u16 = 2;

/// Right hashes for the power, at the same frequency.
fn yields(point: &Point) -> f32 {
    (1.0 - point.errors_ppm.min(1_000_000) as f32 / 1e6) / point.power_mw.max(1) as f32
}

#[derive(Debug, Clone)]
pub struct Search {
    plan: Plan,
    walk: Walk,
    phase: Phase,
    freq: u16,
    vdd: u16,
    bring_up: bool,
    /// The supply tried before this one at the same frequency, the chips not
    /// reset since.
    before: Option<u16>,
    /// At this frequency: where the small steps started, the best supply yet
    /// and what it yields, and how many since were no better.
    from: u16,
    best: Option<(u16, f32)>,
    worse: u8,
    /// The most supply worth trying at this frequency.
    most: u16,
    points: usize,
    /// The first frequency, its best supply and the power of its point.
    first: (u16, Option<u16>, u32),
    /// The power of the last point.
    power_mw: u32,
}

impl Search {
    pub fn new(plan: Plan) -> Self {
        let mut search = Self {
            plan,
            walk: Walk::Rise,
            phase: Phase::Over,
            freq: plan.freq_first_mhz,
            vdd: 0,
            bring_up: true,
            before: None,
            from: 0,
            best: None,
            worse: 0,
            most: 0,
            points: 0,
            first: (plan.freq_first_mhz, None, 0),
            power_mw: 0,
        };
        search.start(Phase::Coarse, plan.vdd_start_mv, plan.vdd_max_mv);
        search
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The setting to try, `None` once the search is over.
    pub fn order(&self) -> Option<Order> {
        let (kind, vdd_mv) = match self.phase {
            Phase::Over => return None,
            Phase::Coarse | Phase::Down | Phase::Up => (Kind::Probe, self.vdd),
            Phase::Point => (
                Kind::Measure,
                (self.vdd + self.plan.vdd_margin_mv).min(self.plan.vdd_max_mv),
            ),
        };
        Some(Order {
            kind,
            setting: Setting {
                vdd_mv,
                freq_mhz: self.freq,
                die_target: self.plan.die_target,
            },
            bring_up: self.bring_up,
        })
    }

    /// What came of the setting tried. True for a point of the curve.
    pub fn report(&mut self, verdict: Verdict, point: &Point) -> bool {
        let Some(order) = self.order() else {
            return false;
        };
        let vdd_mv = order.setting.vdd_mv;
        let before = self.before.take().filter(|_| !order.bring_up);
        self.bring_up = verdict == Verdict::Dead;
        if verdict != Verdict::Dead {
            self.before = Some(vdd_mv);
        } else if before.is_some_and(|mv| mv < vdd_mv) {
            // the lower supply may have stopped the domain, too late to show
            // in its counts: the same again, the chips reset
            return false;
        }
        match (self.phase, verdict) {
            // what was better under it stays within the limit
            (Phase::Up, Verdict::Limit) if self.best.is_some() => self.settle(),
            (_, Verdict::Limit) => self.limited(),
            (Phase::Point, Verdict::Dead) => {
                self.vdd += self.plan.vdd_step_mv;
                if self.vdd > self.plan.vdd_max_mv {
                    self.give_up();
                }
            }
            (Phase::Point, _) => {
                self.pointed(point.power_mw);
                return true;
            }
            _ => self.climb(verdict, point),
        }
        false
    }

    /// To a frequency's first supply.
    fn start(&mut self, phase: Phase, vdd_mv: u16, most_mv: u16) {
        self.phase = phase;
        self.most = most_mv.min(self.plan.vdd_max_mv);
        self.vdd = vdd_mv.clamp(self.plan.vdd_min_mv, self.most);
        self.from = self.vdd;
        self.best = None;
        self.worse = 0;
    }

    /// From a supply tried to the next one.
    fn climb(&mut self, verdict: Verdict, point: &Point) {
        let now = yields(point);
        match self.best {
            _ if verdict == Verdict::Dead => self.worse = WORSE,
            Some((_, best)) if now <= best * FAR_WORSE => self.worse = WORSE,
            Some((_, best)) if now <= best => self.worse += 1,
            _ => {
                self.best = Some((self.vdd, now));
                self.worse = 0;
            }
        }
        let floor = self.vdd <= self.plan.vdd_min_mv;
        match self.phase {
            Phase::Coarse if self.worse == 0 && !floor => self.lower_supply(self.plan.vdd_drop_mv),
            // the small steps start at the best of the large ones
            Phase::Coarse => match self.best {
                Some((best, _)) if best > self.plan.vdd_min_mv => {
                    self.phase = Phase::Down;
                    (self.vdd, self.from, self.worse) = (best, best, 0);
                    self.lower_supply(self.plan.vdd_step_mv);
                }
                _ => self.rise(),
            },
            Phase::Down if self.worse < WORSE && !floor => {
                self.lower_supply(self.plan.vdd_step_mv);
            }
            Phase::Down => match self.best {
                Some((best, _)) if best < self.from => self.settle(),
                _ => self.rise(),
            },
            // the chips do not hold any supply yet, or each one is better
            _ if self.best.is_none() || self.worse == 0 => self.raise_supply(),
            _ => self.settle(),
        }
    }

    fn lower_supply(&mut self, step_mv: u16) {
        self.vdd = self
            .vdd
            .saturating_sub(step_mv.max(1))
            .max(self.plan.vdd_min_mv);
    }

    /// Up from where the small steps started.
    fn rise(&mut self) {
        self.phase = Phase::Up;
        self.vdd = self.from;
        self.raise_supply();
    }

    fn raise_supply(&mut self) {
        self.vdd += self.plan.vdd_step_mv.max(1);
        if self.vdd > self.most {
            self.settle();
        }
    }

    /// The frequency's best supply is known: its point.
    fn settle(&mut self) {
        match self.best {
            Some((best, _)) => {
                self.vdd = best;
                self.phase = Phase::Point;
            }
            None => self.give_up(),
        }
    }

    /// The chips do not hold the frequency, nor the ones past it.
    fn give_up(&mut self) {
        match self.walk {
            Walk::Rise if self.first.1.is_some() => self.fall(),
            _ => self.phase = Phase::Over,
        }
    }

    fn limited(&mut self) {
        match (self.walk, self.first.1) {
            // the first frequency already takes too much
            (Walk::Rise, None) if self.freq > self.plan.freq_min_mhz => {
                self.freq = self.lower();
                self.first.0 = self.freq;
                self.start(Phase::Coarse, self.plan.vdd_start_mv, self.plan.vdd_max_mv);
            }
            _ => self.give_up(),
        }
    }

    /// The frequency's point was measured: on to the next one.
    fn pointed(&mut self, power_mw: u32) {
        self.points += 1;
        self.before = None;
        if self.first.1.is_none() {
            self.first.1 = Some(self.vdd);
            self.first.2 = power_mw;
        }
        let less = power_mw < self.power_mw;
        self.power_mw = power_mw;
        if self.points >= MAX_POINTS {
            self.phase = Phase::Over;
            return;
        }
        match self.walk {
            Walk::Rise if self.freq < self.plan.freq_max_mhz => {
                self.freq =
                    (self.freq + self.plan.freq_step_mhz.max(1)).min(self.plan.freq_max_mhz);
                self.start(
                    Phase::Down,
                    self.vdd + RISE_STEPS * self.plan.vdd_step_mv,
                    self.plan.vdd_max_mv,
                );
            }
            Walk::Rise => self.fall(),
            // fewer hashes for no less power: so would the frequencies under
            Walk::Fall if !less => self.phase = Phase::Over,
            Walk::Fall => self.down(),
        }
    }

    /// Back to the first frequency, to go down from it.
    fn fall(&mut self) {
        let (freq, vdd, power_mw) = self.first;
        self.walk = Walk::Fall;
        self.freq = freq;
        self.vdd = vdd.unwrap_or(self.plan.vdd_start_mv);
        self.power_mw = power_mw;
        self.down();
    }

    /// To the frequency under this one.
    fn down(&mut self) {
        if self.freq <= self.plan.freq_min_mhz {
            self.phase = Phase::Over;
            return;
        }
        self.freq = self.lower();
        let above = self.vdd;
        self.start(
            Phase::Down,
            above,
            above + RISE_STEPS * self.plan.vdd_step_mv,
        );
    }

    fn lower(&self) -> u16 {
        self.freq
            .saturating_sub(self.plan.freq_step_mhz.max(1))
            .max(self.plan.freq_min_mhz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENVELOPE: Envelope = Envelope {
        freq_min_mhz: 100,
        freq_max_mhz: 600,
        vdd_min_mv: 700,
        vdd_max_mv: 1200,
        power_max_mw: 80_000,
        hashrate_max_ghs: 4_900,
    };
    const STEPS: Steps = Steps {
        freq_mhz: 50,
        freq_first_mhz: 400,
        vdd_start_mv: 1150,
        vdd_step_mv: 10,
        vdd_drop_mv: 50,
        vdd_margin_mv: 10,
        die_target: 70_00,
        die_target_max: 75_00,
    };

    /// Chips by the supply they need at a frequency, where 2 % of their
    /// hashes are wrong: e times more every 12 mV under it.
    struct Chips<F, W> {
        need: F,
        /// This far under it, a domain stops.
        stop_mv: u16,
        /// The share wrong at a frequency whatever the supply.
        slow: W,
    }

    impl<F: Fn(u16) -> u16, W: Fn(u16) -> f32> Chips<F, W> {
        fn point(&self, setting: Setting) -> Point {
            let (mhz, mv) = (f32::from(setting.freq_mhz), f32::from(setting.vdd_mv));
            let short = f32::from((self.need)(setting.freq_mhz)) - mv;
            let wrong = (0.02 * (short / 12.0).exp() + (self.slow)(setting.freq_mhz)).min(1.0);
            // the supply squared by the frequency, over what always leaks
            let mw = (mv / 1000.0).powi(2) * mhz * 80.0 + 6_400.0;
            Point {
                setting,
                power_mw: mw as u32,
                hashrate_ghs: (mhz * 8.0 * (1.0 - wrong)) as u32,
                die_temp: 60_00,
                fan_pct: 20,
                errors_ppm: (wrong * 1e6) as u32,
            }
        }

        fn stops(&self, setting: &Setting) -> bool {
            setting.vdd_mv + self.stop_mv <= (self.need)(setting.freq_mhz)
        }

        /// The least mJ for a right hash at the frequency, whatever the
        /// supply.
        fn best(&self, freq_mhz: u16) -> f32 {
            (700..=1200)
                .map(|vdd_mv| Setting {
                    vdd_mv,
                    freq_mhz,
                    die_target: 0,
                })
                .filter(|s| !self.stops(s))
                .map(|s| cost(&self.point(s)))
                .fold(f32::MAX, f32::min)
        }
    }

    fn cost(p: &Point) -> f32 {
        p.power_mw as f32 / p.hashrate_ghs as f32
    }

    fn never(_: u16) -> f32 {
        0.0
    }

    /// Every setting tried, then the points by rising frequency.
    fn run<F: Fn(u16) -> u16, W: Fn(u16) -> f32>(
        config: DiagConfig,
        chips: &Chips<F, W>,
        limit: impl Fn(&Setting) -> bool,
    ) -> (Vec<Order>, Vec<Point>) {
        let mut search = Search::new(Plan::new(&ENVELOPE, &STEPS, &config).unwrap());
        let (mut tried, mut points) = (Vec::new(), Vec::new());
        while let Some(order) = search.order() {
            tried.push(order);
            assert!(tried.len() < 300, "the search does not end");
            let point = chips.point(order.setting);
            let verdict = if limit(&order.setting) {
                Verdict::Limit
            } else if chips.stops(&order.setting) {
                Verdict::Dead
            } else if point.errors_ppm > 20_000 {
                Verdict::Weak
            } else {
                Verdict::Good
            };
            if search.report(verdict, &point) {
                assert_eq!(order.kind, Kind::Measure);
                points.push(point);
            }
        }
        points.sort_by_key(|p| p.setting.freq_mhz);
        (tried, points)
    }

    #[test]
    fn it_finds_the_best_supply_of_each_frequency() {
        // domains that stop well under it, or close
        for (stop_mv, most) in [(100, 1), (30, 6), (12, 14)] {
            for slope in [2, 3, 5] {
                let chips = Chips {
                    need: |f| 860 + f * slope / 10,
                    stop_mv,
                    slow: never,
                };
                let (tried, points) = run(DiagConfig::default(), &chips, |_| false);
                assert_eq!(points.len(), 11, "{slope} {stop_mv}");
                for p in &points {
                    let best = chips.best(p.setting.freq_mhz);
                    assert!(cost(p) < best * 1.02, "{p:?}: {} for {best}", cost(p));
                    assert!(p.errors_ppm < 40_000, "{p:?}");
                }
                assert_eq!(points[0].setting.freq_mhz, 100);
                assert_eq!(points[10].setting.freq_mhz, 600);
                assert!(tried[0].bring_up);
                let ups = tried.iter().filter(|o| o.bring_up).count();
                assert!(ups <= most, "{ups} bring-ups, {slope} {stop_mv}");
                assert!(tried.len() < 75, "{} settings", tried.len());
            }
        }
    }

    /// A domain that stops at the end of a trial shows in the next one only:
    /// the same points as when it shows at once.
    #[test]
    fn a_domain_lost_unseen_costs_no_supply() {
        for (stop_mv, slope) in [(30, 3), (20, 5), (12, 2), (12, 4)] {
            let chips = Chips {
                need: |f| 860 + f * slope / 10,
                stop_mv,
                slow: never,
            };
            let config = DiagConfig::default();
            let (_, seen) = run(config, &chips, |_| false);
            let mut search = Search::new(Plan::new(&ENVELOPE, &STEPS, &config).unwrap());
            let (mut lost, mut points, mut tried) = (false, Vec::new(), 0);
            while let Some(order) = search.order() {
                tried += 1;
                assert!(tried < 300, "the search does not end");
                lost &= !order.bring_up;
                let point = chips.point(order.setting);
                let verdict = if lost { Verdict::Dead } else { Verdict::Weak };
                lost |= chips.stops(&order.setting);
                if search.report(verdict, &point) {
                    points.push(point);
                }
            }
            points.sort_by_key(|p| p.setting.freq_mhz);
            assert_eq!(points.len(), seen.len());
            for (p, s) in points.iter().zip(&seen) {
                assert!(cost(p) < cost(s) * 1.01, "{p:?} {s:?}");
            }
        }
    }

    #[test]
    fn it_stays_within_the_supply() {
        // chips that hold everything: the floor, plus the margin
        let chips = |need: fn(u16) -> u16| Chips {
            need,
            stop_mv: 30,
            slow: never,
        };
        let (_, points) = run(DiagConfig::default(), &chips(|_| 0), |_| false);
        assert_eq!(points.len(), 11);
        assert!(points.iter().all(|p| p.setting.vdd_mv == 710));
        // chips that need more than the most: the points under it
        let (tried, points) = run(DiagConfig::default(), &chips(|f| 750 + f), |_| false);
        assert_eq!(points.last().unwrap().setting.freq_mhz, 450);
        assert!(tried.iter().all(|o| o.setting.vdd_mv <= 1200));
        // chips that hold nothing: no point, and an end
        let (tried, points) = run(DiagConfig::default(), &chips(|_| 2000), |_| false);
        assert!(points.is_empty());
        assert_eq!(tried.len(), 6);
    }

    #[test]
    fn frequencies_too_low_for_the_chips_are_points_too() {
        let chips = Chips {
            need: |f| 860 + f * 4 / 10,
            stop_mv: 40,
            slow: |f| if f < 200 { 0.2 } else { 0.0 },
        };
        let (_, points) = run(DiagConfig::default(), &chips, |_| false);
        assert_eq!(points.len(), 11);
        for p in &points {
            let best = chips.best(p.setting.freq_mhz);
            assert!(cost(p) < best * 1.02, "{p:?}: {} for {best}", cost(p));
        }
    }

    #[test]
    fn a_limit_ends_the_rise() {
        let chips = Chips {
            need: |_| 900,
            stop_mv: 30,
            slow: never,
        };
        let config = DiagConfig::default();
        let last = |points: &[Point]| points.last().unwrap().setting.freq_mhz;
        let (tried, points) = run(config, &chips, |s| s.freq_mhz > 400);
        assert_eq!((last(&points), points.len()), (400, 7));
        let over = tried.iter().filter(|o| o.setting.freq_mhz > 400);
        assert_eq!(over.count(), 1);
        // a limit the first frequency is over: from the first one under it
        let (_, points) = run(config, &chips, |s| s.freq_mhz > 250);
        assert_eq!((last(&points), points.len()), (250, 4));
        // one that nothing is under
        let (tried, points) = run(config, &chips, |_| true);
        assert!(points.is_empty());
        assert_eq!(tried.len(), 7);
        // a limit met on the way up, over a supply that holds
        let rising = Chips {
            need: |f| 700 + f * 8 / 10,
            stop_mv: 30,
            slow: never,
        };
        let (_, points) = run(config, &rising, |s| s.freq_mhz > 400 && s.vdd_mv > 1110);
        assert_eq!(last(&points), 500);
    }

    #[test]
    fn a_request_narrows_the_envelope_and_never_widens_it() {
        let config = DiagConfig {
            freq_min_mhz: Some(10),
            freq_max_mhz: Some(330),
            power_max_mw: Some(500_000),
            die_target: Some(90_00),
        };
        let plan = Plan::new(&ENVELOPE, &STEPS, &config).unwrap();
        assert_eq!((plan.freq_min_mhz, plan.freq_max_mhz), (100, 330));
        assert_eq!((plan.power_max_mw, plan.die_target), (80_000, 75_00));
        // the highest frequency is tried though off the steps
        let chips = Chips {
            need: |_| 900,
            stop_mv: 30,
            slow: never,
        };
        let (_, points) = run(config, &chips, |_| false);
        assert_eq!(points.last().unwrap().setting.freq_mhz, 330);
        let none = DiagConfig {
            freq_min_mhz: Some(400),
            freq_max_mhz: Some(300),
            ..Default::default()
        };
        assert_eq!(Plan::new(&ENVELOPE, &STEPS, &none), Err(DiagError::Range));
    }
}
