//! The hashrate a board gives for each electrical power: the points of its
//! diagnosis, and the settings between them.

use heapless::Vec;
use nebula_hicd::{Point, Setting};

use crate::MAX_POINTS;

/// The supply comes by steps of this, mV.
const VDD_STEP_MV: u16 = 5;
/// A board within this share of its power is where it was asked, percent.
const TRIM_WITHIN_PCT: u32 = 2;
/// The least and the largest correction of the frequency, MHz.
const TRIM_LEAST_MHZ: f32 = 3.0;
const TRIM_MOST_MHZ: f32 = 25.0;

/// Points by rising power, each hashing more than the one before.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Curve {
    points: Vec<Point, MAX_POINTS>,
}

/// From `a` to `b`, `t` of the way.
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The point `t` of the way from `a` to `b`. The best supply bends upward
/// with the frequency: the straight line between two points is over it.
fn between(a: &Point, b: &Point, t: f32) -> Point {
    let f = |g: fn(&Point) -> f32| mix(g(a), g(b), t);
    let vdd = f(|p| f32::from(p.setting.vdd_mv));
    Point {
        setting: Setting {
            vdd_mv: (libm::ceilf(vdd - 0.01) as u16).next_multiple_of(VDD_STEP_MV),
            freq_mhz: libm::roundf(f(|p| f32::from(p.setting.freq_mhz))) as u16,
            die_target: a.setting.die_target.min(b.setting.die_target),
        },
        power_mw: f(|p| p.power_mw as f32) as u32,
        hashrate_ghs: f(|p| p.hashrate_ghs as f32) as u32,
        die_temp: f(|p| f32::from(p.die_temp)) as i16,
        fan_pct: f(|p| f32::from(p.fan_pct)) as u8,
        errors_ppm: f(|p| p.errors_ppm as f32) as u32,
    }
}

impl Curve {
    /// The curve through `points`, without those that another beats: as much
    /// hashrate or more for less power.
    pub fn new(points: impl IntoIterator<Item = Point>) -> Self {
        let mut all: Vec<Point, MAX_POINTS> = points.into_iter().take(MAX_POINTS).collect();
        all.sort_unstable_by_key(|p| (p.power_mw, core::cmp::Reverse(p.hashrate_ghs)));
        let mut points = Vec::<Point, MAX_POINTS>::new();
        for p in all {
            if points
                .last()
                .is_none_or(|l| p.hashrate_ghs > l.hashrate_ghs)
            {
                let _ = points.push(p);
            }
        }
        Self { points }
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// The least and the most power the board steers between, mW.
    pub fn range_mw(&self) -> Option<(u32, u32)> {
        Some((self.points.first()?.power_mw, self.points.last()?.power_mw))
    }

    /// The best the board does with `power_mw`: its highest point when given
    /// more than it takes, `None` when given less than its lowest.
    pub fn at_power(&self, power_mw: u32) -> Option<Point> {
        let above = self.points.iter().position(|p| p.power_mw >= power_mw);
        match above {
            Some(0) => self
                .points
                .first()
                .filter(|p| p.power_mw == power_mw)
                .copied(),
            Some(i) => {
                let (a, b) = (&self.points[i - 1], &self.points[i]);
                let t = (power_mw - a.power_mw) as f32 / (b.power_mw - a.power_mw) as f32;
                Some(between(a, b, t))
            }
            None => self.points.last().copied(),
        }
    }

    /// What the board does at `freq_mhz`, within the curve's frequencies.
    pub fn at_freq(&self, freq_mhz: u16) -> Option<Point> {
        let above = self
            .points
            .iter()
            .position(|p| p.setting.freq_mhz >= freq_mhz);
        let point = match above {
            Some(0) => *self.points.first()?,
            Some(i) => {
                let (a, b) = (&self.points[i - 1], &self.points[i]);
                let (fa, fb) = (a.setting.freq_mhz, b.setting.freq_mhz);
                between(a, b, f32::from(freq_mhz - fa) / f32::from(fb - fa))
            }
            None => *self.points.last()?,
        };
        Some(point)
    }

    /// The setting that brings a board asked for `target_mw`, which takes
    /// `power_mw` at `freq_mhz`, closer to it: what its chips take moves with
    /// their temperature. `None` when it is close enough, or at an end of its
    /// curve.
    pub fn trim(&self, freq_mhz: u16, power_mw: u32, target_mw: u32) -> Option<Setting> {
        let (first, last) = (self.points.first()?, self.points.last()?);
        if power_mw.abs_diff(target_mw) <= target_mw * TRIM_WITHIN_PCT / 100 {
            return None;
        }
        let i = self
            .points
            .iter()
            .position(|p| p.setting.freq_mhz >= freq_mhz)
            .unwrap_or(self.points.len() - 1)
            .max(1);
        let (a, b) = (self.points.get(i - 1)?, self.points.get(i)?);
        let mhz = f32::from(b.setting.freq_mhz) - f32::from(a.setting.freq_mhz);
        let mw = (b.power_mw - a.power_mw) as f32;
        if mhz <= 0.0 || mw <= 0.0 {
            return None;
        }
        let off = (target_mw as f32 - power_mw as f32) * mhz / mw;
        let to = f32::from(freq_mhz) + off.clamp(-TRIM_MOST_MHZ, TRIM_MOST_MHZ);
        let to = to.clamp(
            f32::from(first.setting.freq_mhz),
            f32::from(last.setting.freq_mhz),
        );
        if libm::fabsf(to - f32::from(freq_mhz)) < TRIM_LEAST_MHZ {
            return None;
        }
        Some(self.at_freq(libm::roundf(to) as u16)?.setting)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn point(freq_mhz: u16, vdd_mv: u16, power_mw: u32, hashrate_ghs: u32) -> Point {
        Point {
            setting: Setting {
                vdd_mv,
                freq_mhz,
                die_target: 70_00,
            },
            power_mw,
            hashrate_ghs,
            die_temp: 60_00,
            fan_pct: 20,
            errors_ppm: 100,
        }
    }

    fn curve() -> Curve {
        Curve::new([
            point(300, 950, 24_000, 2_440),
            point(100, 850, 10_000, 810),
            point(500, 1050, 45_000, 4_070),
            point(600, 1140, 66_000, 4_880),
        ])
    }

    #[test]
    fn it_gives_the_best_setting_for_a_power() {
        let c = curve();
        assert_eq!(c.range_mw(), Some((10_000, 66_000)));
        assert_eq!(c.at_power(24_000).unwrap().setting.freq_mhz, 300);
        // half way in power between 300 and 500 MHz
        let p = c.at_power(34_500).unwrap();
        assert_eq!((p.setting.freq_mhz, p.setting.vdd_mv), (400, 1000));
        assert_eq!((p.power_mw, p.hashrate_ghs), (34_500, 3_255));
        // the supply is rounded up
        let p = c.at_power(25_000).unwrap();
        assert_eq!((p.setting.freq_mhz, p.setting.vdd_mv), (310, 955));
        // beyond the ends
        assert_eq!(c.at_power(500_000), c.points().last().copied());
        assert_eq!(c.at_power(9_999), None);
        assert_eq!(Curve::default().at_power(20_000), None);
    }

    #[test]
    fn points_another_beats_are_left_out() {
        let c = Curve::new([
            point(300, 950, 24_000, 2_440),
            point(350, 1150, 40_000, 2_400),
            point(400, 1000, 35_000, 3_260),
        ]);
        let mhz: std::vec::Vec<u16> = c.points().iter().map(|p| p.setting.freq_mhz).collect();
        assert_eq!(mhz, [300, 400]);
    }

    #[test]
    fn it_follows_the_power_asked() {
        let c = curve();
        // within 2 %
        assert_eq!(c.trim(400, 35_000, 34_500), None);
        // 5 % over: down, by what the curve's slope says
        let s = c.trim(400, 36_225, 34_500).unwrap();
        assert_eq!((s.freq_mhz, s.vdd_mv), (384, 995));
        // far under: up, but by one correction at most
        let s = c.trim(400, 20_000, 60_000).unwrap();
        assert_eq!(s.freq_mhz, 425);
        // at the ends there is nowhere to go
        assert_eq!(c.trim(600, 60_000, 90_000), None);
        assert_eq!(c.trim(100, 11_000, 5_000), None);
    }

    #[test]
    fn the_trim_settles() {
        // chips that take 8 % more than when they were diagnosed
        let c = curve();
        let takes = |f: u16| {
            let i = c
                .points()
                .iter()
                .position(|p| p.setting.freq_mhz >= f)
                .unwrap()
                .max(1);
            let (a, b) = (c.points()[i - 1], c.points()[i]);
            let t = f32::from(f - a.setting.freq_mhz)
                / f32::from(b.setting.freq_mhz - a.setting.freq_mhz);
            (mix(a.power_mw as f32, b.power_mw as f32, t) * 1.08) as u32
        };
        let target = 50_000;
        let mut f = c.at_power(target).unwrap().setting.freq_mhz;
        let mut moves = 0;
        while let Some(s) = c.trim(f, takes(f), target) {
            f = s.freq_mhz;
            moves += 1;
            assert!(moves < 5, "{f} MHz, {} mW", takes(f));
        }
        assert!(takes(f).abs_diff(target) <= 1_000, "{} mW", takes(f));
    }
}
