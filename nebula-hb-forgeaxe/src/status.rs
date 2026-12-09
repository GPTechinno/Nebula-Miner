//! The board's [`Status`], kept up to date by the chain and cooling tasks,
//! and the state they share.

use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use nebula_hicd::Status;

const IDLE: Status = Status {
    hashing: false,
    asic_cnt: 0,
    freq_mhz: 0,
    vin_mv: 0,
    vdd_mv: 0,
    idd_ma: 0,
    temp_left: None,
    temp_right: None,
    temp_asic: None,
    jobs: 0,
    nonces: 0,
    rx_dropped: 0,
};
static STATUS: Mutex<CriticalSectionRawMutex, Cell<Status>> = Mutex::new(Cell::new(IDLE));

/// The chips are powered: their diodes can be read.
static POWERED: AtomicBool = AtomicBool::new(false);
/// A temperature went over its limit: the chain stops and stays off until
/// it cools down.
static OVERHEAT: AtomicBool = AtomicBool::new(false);

pub fn get() -> Status {
    STATUS.lock(Cell::get)
}

pub fn update(f: impl FnOnce(&mut Status)) {
    STATUS.lock(|c| {
        let mut s = c.get();
        f(&mut s);
        c.set(s);
    });
}

pub fn set_powered(on: bool) {
    POWERED.store(on, Ordering::Relaxed);
}

pub fn powered() -> bool {
    POWERED.load(Ordering::Relaxed)
}

pub fn set_overheat(hot: bool) {
    OVERHEAT.store(hot, Ordering::Relaxed);
}

pub fn overheat() -> bool {
    OVERHEAT.load(Ordering::Relaxed)
}
