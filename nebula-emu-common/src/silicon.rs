//! A chip's silicon around its model: the supply its hash domains need, which
//! grows with their frequency and differs from one domain to the next. Under
//! it a domain makes errors; well under it, it stops until the chip's reset.
//! Too slow a clock makes errors too, whatever the supply.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

use bm13xx_model::{Chip, JobFormat, Model};

/// The supply a domain needs, mV.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Need {
    /// The best domain's, towards 0 MHz, and for each MHz: it gets 2 % of its
    /// hashes wrong there.
    pub base_mv: f64,
    pub mv_per_mhz: f64,
    /// Between the best domain and the worst.
    pub spread_mv: f64,
    /// e times more wrong hashes for each of these under it.
    pub errors_mv: f64,
    /// This far under what it needs, a domain stops.
    pub stop_mv: f64,
    /// The clock, MHz, that leaves one hash in e wrong: the wrong ones go
    /// down as the exponential of the clock's square.
    pub slow_mhz: f64,
}

impl Need {
    /// At 500 MHz, 2 % of wrong hashes at about 1060 mV and a domain stopped
    /// from about 1030 mV down. 24 % of wrong hashes at 100 MHz whatever the
    /// supply, 4 % at 150 and 0.3 % at 200.
    pub const BM1370: Need = Need {
        base_mv: 865.0,
        mv_per_mhz: 0.37,
        spread_mv: 24.0,
        errors_mv: 14.0,
        stop_mv: 40.0,
        slow_mhz: 84.0,
    };

    /// The share of wrong hashes of a clock of `mhz`.
    fn too_slow(&self, mhz: f64) -> f64 {
        (-(mhz / self.slow_mhz).powi(2)).exp()
    }
}

/// The share of wrong hashes of a domain on just the supply it needs.
const NEED_ERRORS: f64 = 0.02;

#[derive(Debug, Default)]
struct State {
    supply_mv: f64,
    /// Needed over [`Need`], mV.
    aged_mv: f64,
    /// By chip address and domain: stopped, and the wrong hashes not counted
    /// yet.
    domains: HashMap<(u8, usize), (bool, f64)>,
}

/// `M` with the counters of a chip that needs its supply.
#[derive(Debug)]
pub struct Silicon<M> {
    model: M,
    need: Need,
    /// The register that counts wrong hashes, and the one that counts the
    /// right ones.
    errors: u8,
    valid: u8,
    state: Mutex<State>,
}

impl<M: Model> Silicon<M> {
    pub fn new(model: M, need: Need, errors: u8, valid: u8) -> Self {
        Silicon {
            model,
            need,
            errors,
            valid,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The chips' supply, V.
    pub fn set_supply(&self, volts: f64) {
        self.state().supply_mv = volts * 1000.0;
    }

    /// The chips need `mv` more than when they were new.
    pub fn set_aged(&self, mv: f64) {
        self.state().aged_mv = mv;
    }

    /// The chips are reset: their domains work again.
    pub fn reset(&self) {
        self.state().domains.clear();
    }

    /// The domains stopped.
    pub fn stopped(&self) -> usize {
        self.state().domains.values().filter(|d| d.0).count()
    }

    /// What domain `domain` of the chip at `address` needs new at `mhz`, mV.
    pub fn needs(&self, address: u8, domain: usize, mhz: f64) -> f64 {
        // the same for a domain each time, any of the spread
        let n = (usize::from(address) * 8 + domain) as f64 * 0.618_034;
        self.need.base_mv + self.need.mv_per_mhz * mhz + self.need.spread_mv * n.fract()
    }

    fn is_stopped(&self, address: u8, domain: usize) -> bool {
        let state = self.state();
        state.domains.get(&(address, domain)).is_some_and(|d| d.0)
    }
}

impl<M: Model> Model for Silicon<M> {
    fn core_returns(&self, chip: &Chip, core: usize) -> bool {
        self.model.core_returns(chip, core)
            && !self.is_stopped(chip.address(), self.model.hash_domain_of(core))
    }

    fn count_hashes(&self, chip: &mut Chip, domain: usize, count: u32) {
        let address = chip.address();
        let core = (0..self.model.core_count()).find(|&c| self.model.hash_domain_of(c) == domain);
        let hz = core.map_or(0, |c| self.model.core_frequency_hz(chip, c));
        let mhz = hz as f64 / 1e6;
        let mut state = self.state();
        let short = self.needs(address, domain, mhz) + state.aged_mv - state.supply_mv;
        let slow = self.need.too_slow(mhz);
        let (stopped, wrong) = state.domains.entry((address, domain)).or_default();
        *stopped |= short >= self.need.stop_mv;
        if *stopped {
            return;
        }
        let short = NEED_ERRORS * (short / self.need.errors_mv).exp();
        *wrong += (short + slow).min(1.0) * f64::from(count);
        let errors = (wrong.floor() as u32).min(count);
        *wrong -= f64::from(errors);
        drop(state);
        self.model.count_hashes(chip, domain, count);
        if errors > 0 {
            chip.set_register(self.errors, chip.register(self.errors).wrapping_add(errors));
            chip.set_register(self.valid, chip.register(self.valid).wrapping_sub(errors));
        }
    }

    // the rest is the model's
    fn name(&self) -> &'static str {
        self.model.name()
    }
    fn chip_id(&self) -> u16 {
        self.model.chip_id()
    }
    fn core_count(&self) -> usize {
        self.model.core_count()
    }
    fn core_small_core_count(&self) -> usize {
        self.model.core_small_core_count()
    }
    fn short_cores(&self) -> &'static [(usize, usize)] {
        self.model.short_cores()
    }
    fn small_cores_of(&self, core: usize) -> usize {
        self.model.small_cores_of(core)
    }
    fn small_core_count(&self) -> usize {
        self.model.small_core_count()
    }
    fn hash_domain_count(&self) -> usize {
        self.model.hash_domain_count()
    }
    fn hash_domain_of(&self, core: usize) -> usize {
        self.model.hash_domain_of(core)
    }
    fn reset_registers(&self) -> &'static [(u8, u32)] {
        self.model.reset_registers()
    }
    fn reset_core_registers(&self) -> &'static [(u8, u16)] {
        self.model.reset_core_registers()
    }
    fn read(&self, chip: &Chip, addr: u8) -> u32 {
        self.model.read(chip, addr)
    }
    fn write(&self, chip: &mut Chip, addr: u8, value: u32) {
        self.model.write(chip, addr, value)
    }
    fn second(&self, chip: &mut Chip) {
        self.model.second(chip)
    }
    fn core_read(&self, chip: &Chip, core: usize, id: u8) -> u16 {
        self.model.core_read(chip, core, id)
    }
    fn core_write(&self, chip: &mut Chip, core: usize, id: u8, value: u8) {
        self.model.core_write(chip, core, id, value)
    }
    fn baudrate(&self, chip: &Chip) -> u32 {
        self.model.baudrate(chip)
    }
    fn job_format(&self, chip: &Chip) -> JobFormat {
        self.model.job_format(chip)
    }
    fn core_frequency_hz(&self, chip: &Chip, core: usize) -> u64 {
        self.model.core_frequency_hz(chip, core)
    }
    fn count_nonce(&self, chip: &mut Chip) {
        self.model.count_nonce(chip)
    }
    fn ticket_mask(&self, chip: &Chip) -> u32 {
        self.model.ticket_mask(chip)
    }
    fn nonce_count_bits(&self, chip: &Chip) -> u32 {
        self.model.nonce_count_bits(chip)
    }
    fn nonce(&self, chip: &Chip, core: usize, small_core: usize, count: u32) -> u32 {
        self.model.nonce(chip, core, small_core, count)
    }
    fn locate(&self, chip: &Chip, nonce: u32, small_core: usize) -> Option<(usize, u32)> {
        self.model.locate(chip, nonce, small_core)
    }
    fn version_mask(&self, chip: &Chip) -> u16 {
        self.model.version_mask(chip)
    }
    fn sweep_ns(&self, chip: &Chip) -> Option<u64> {
        self.model.sweep_ns(chip)
    }
}
