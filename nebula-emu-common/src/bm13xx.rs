//! A board's chain of BM13xx: `bm13xx-model`'s [`Chain`], with a chip
//! crate's model (`bm1362::model::Bm1362`, `bm1370::model::Bm1370`), on a
//! SoC's UART through a [`Line`]; what its chips draw ([`Power`]) and what a
//! window shows of it ([`hashing`], [`frequency_mhz`], [`hashrate`]).

pub use bm13xx_model::{Chain, Model, Stats};

const PS_PER_S: u64 = 1_000_000_000_000;
/// A start bit, eight data bits, a stop bit.
const BITS_PER_CHAR: u64 = 10;

/// A chain of `count` chips of `model`, in reset, whose responses a [`Line`]
/// paces.
pub fn chain<M: Model>(model: M, count: usize) -> Chain<M> {
    let mut chain = Chain::new(model, count);
    chain.set_paced(false);
    chain
}

/// The serial line between a SoC's UART and its chain.
#[derive(Debug, Clone)]
pub struct Line {
    /// The hashes the host computes for the chips at each exchange.
    pub hash_budget: u64,
    /// When the last character on its way to the UART ends, ps.
    free: u64,
}

impl Default for Line {
    fn default() -> Self {
        Line {
            hash_budget: 2000,
            free: 0,
        }
    }
}

impl Line {
    /// One exchange at `now`, ps. The chain's time comes to `now`, it takes
    /// the characters the UART sent (`sent`: the end of each, the byte, the
    /// baud rate) and hashes [`Line::hash_budget`] hashes. Its responses come
    /// back at the chips' rate, one character after another from `now` on,
    /// as the UART takes them: the end of each, the byte, the baud rate.
    pub fn exchange<M: Model>(
        &mut self,
        chain: &mut Chain<M>,
        now: u64,
        sent: &[(u64, u8, u32)],
        mut trace: Option<&mut Vec<String>>,
    ) -> Vec<(u64, u8, u32)> {
        chain.advance((now / 1000).saturating_sub(chain.now_ns()));
        for run in sent.chunk_by(|a, b| a.2 == b.2) {
            let bytes: Vec<u8> = run.iter().map(|s| s.1).collect();
            if let Some(t) = trace.as_mut() {
                t.push(format!("to chain at {} baud: {}", run[0].2, hex(&bytes)));
            }
            chain.receive_at(run[0].2, &bytes);
        }
        chain.search(self.hash_budget.min(u64::from(u32::MAX)) as u32);
        let mut bytes = vec![0; chain.readable()];
        chain.read(&mut bytes);
        let baud = chain.baudrate();
        if bytes.is_empty() || baud == 0 {
            return Vec::new();
        }
        if let Some(t) = trace {
            t.push(format!("from chain at {baud} baud: {}", hex(&bytes)));
        }
        let char_time = BITS_PER_CHAR * PS_PER_S / u64::from(baud);
        bytes
            .into_iter()
            .map(|b| {
                self.free = self.free.max(now) + char_time;
                (self.free, b, baud)
            })
            .collect()
    }
}

/// What a chip draws: hashing at `nominal_mhz` across `nominal_v`, and
/// powered without work, W. The difference goes with its hash clocks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Power {
    pub hashing_w: f64,
    pub idle_w: f64,
    pub nominal_mhz: f64,
    pub nominal_v: f64,
}

impl Power {
    pub const BM1362: Power = Power {
        hashing_w: 8.0,
        idle_w: 0.8,
        nominal_mhz: 525.0,
        nominal_v: 0.35,
    };
    /// 16.2 W at 600 MHz and 1.15 V: 13.2 J/TH.
    pub const BM1370: Power = Power {
        hashing_w: 16.2,
        idle_w: 1.5,
        nominal_mhz: 600.0,
        nominal_v: 1.15,
    };

    /// What the chips of `chain` draw with `vcore` across each, W: nothing in
    /// reset.
    pub fn chain_w<M: Model>(&self, chain: &mut Chain<M>, vcore: f64) -> f64 {
        if chain.in_reset() {
            return 0.0;
        }
        let v2 = (vcore / self.nominal_v).powi(2);
        let nominal_rate = self.nominal_mhz * 1e6 * chain.model().small_core_count() as f64;
        (0..chain.len())
            .map(|i| {
                let rate = if chain.hashing(i) {
                    chain.chip_hashrate(i) as f64 / nominal_rate
                } else {
                    0.0
                };
                (self.idle_w + (self.hashing_w - self.idle_w) * rate) * v2
            })
            .sum()
    }
}

/// Some chip of `chain` has its last job.
pub fn hashing<M: Model>(chain: &Chain<M>) -> bool {
    (0..chain.len()).any(|i| chain.hashing(i))
}

/// What chip `index` hashes with work, hashes per second: each core at its
/// hash clock, on each of its small cores.
fn chip_rate<M: Model>(chain: &Chain<M>, index: usize) -> f64 {
    let model = chain.model();
    (0..model.core_count())
        .map(|core| chain.core_frequency_hz(index, core) as f64 * model.small_cores_of(core) as f64)
        .sum()
}

/// The first chip's hash clock, MHz: its cores' mean, weighted by their small
/// cores.
pub fn frequency_mhz<M: Model>(chain: &Chain<M>) -> f64 {
    if chain.is_empty() {
        return 0.0;
    }
    chip_rate(chain, 0) / chain.model().small_core_count() as f64 / 1e6
}

/// What the chips with the chain's last job hash, hashes per second.
pub fn hashrate<M: Model>(chain: &Chain<M>) -> f64 {
    (0..chain.len())
        .filter(|&i| chain.hashing(i))
        .map(|i| chip_rate(chain, i))
        .sum()
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}
