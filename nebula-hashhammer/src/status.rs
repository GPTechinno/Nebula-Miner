//! The board's [`Status`], kept up to date by the chain and cooling tasks,
//! and the state they share.

use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::Instant;
use nebula_hicd::Status;

use crate::board::{MAX_BLIND, MAX_CHAIN_SILENCE, Model};

const IDLE: Status = Status {
    hashing: false,
    asic_cnt: 0,
    freq_mhz: 0,
    vin_mv: 0,
    vdd_mv: 0,
    idd_ma: 0,
    power_mw: None,
    temp_left: None,
    temp_right: None,
    temp_asic: None,
    jobs: 0,
    nonces: 0,
    rx_dropped: 0,
};
static STATUS: Mutex<CriticalSectionRawMutex, Cell<Status>> = Mutex::new(Cell::new(IDLE));

/// The board last connected, kept while its supply is off.
static MODEL: Mutex<CriticalSectionRawMutex, Cell<Option<Model>>> = Mutex::new(Cell::new(None));
/// The board is powered and its bus is this module's: its I2C devices can
/// be reached. Counts the connections, so that a task sees a new one.
static LINKS: AtomicU32 = AtomicU32::new(0);
static LINKED: AtomicBool = AtomicBool::new(false);
/// The chips are powered: their diodes can be read.
static POWERED: AtomicBool = AtomicBool::new(false);
/// A temperature went over its limit: the chain stops and stays off until
/// it cools down.
static OVERHEAT: AtomicBool = AtomicBool::new(false);
/// The fan does not turn while the chips are powered: the chain stops.
static FAN_STOPPED: AtomicBool = AtomicBool::new(false);
/// When every die's temperature was last read, or the chips powered.
static DIES_SEEN: Mutex<CriticalSectionRawMutex, Cell<Instant>> =
    Mutex::new(Cell::new(Instant::MIN));
/// When the chain task, which turns the supply off, last ran.
static CHAIN_SEEN: Mutex<CriticalSectionRawMutex, Cell<Instant>> =
    Mutex::new(Cell::new(Instant::MIN));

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

/// Which board this is, once one was connected.
pub fn model() -> Option<Model> {
    MODEL.lock(Cell::get)
}

pub fn set_model(model: Model) {
    MODEL.lock(|c| c.set(Some(model)));
}

pub fn set_linked(on: bool) {
    if on {
        // the chain task alone counts
        LINKS.store(
            LINKS.load(Ordering::Relaxed).wrapping_add(1),
            Ordering::Relaxed,
        );
    }
    LINKED.store(on, Ordering::Relaxed);
}

/// The current connection to the board, if any.
pub fn link() -> Option<u32> {
    LINKED
        .load(Ordering::Relaxed)
        .then(|| LINKS.load(Ordering::Relaxed))
}

pub fn set_powered(on: bool) {
    dies_seen();
    FAN_STOPPED.store(false, Ordering::Relaxed);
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

pub fn set_fan_stopped() {
    FAN_STOPPED.store(true, Ordering::Relaxed);
}

pub fn fan_stopped() -> bool {
    FAN_STOPPED.load(Ordering::Relaxed)
}

/// Every die's temperature was read, or none can be yet.
pub fn dies_seen() {
    DIES_SEEN.lock(|c| c.set(Instant::now()));
}

/// The chips are powered and a die's temperature is missing for too long.
pub fn blind() -> bool {
    powered() && DIES_SEEN.lock(Cell::get).elapsed() > MAX_BLIND
}

/// The chain task runs.
pub fn chain_seen() {
    CHAIN_SEEN.lock(|c| c.set(Instant::now()));
}

/// The chain task ran lately.
pub fn chain_alive() -> bool {
    CHAIN_SEEN.lock(Cell::get).elapsed() < MAX_CHAIN_SILENCE
}
