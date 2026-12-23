//! The board's [`Status`], kept up to date by the chain and cooling tasks,
//! and the state they share.

use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicI16, AtomicU8, Ordering},
};

use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::Instant;
use nebula_hicd::Status;

use crate::board::{FAN_TARGET_DIE, MAX_BLIND, MAX_CHAIN_SILENCE};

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

/// The chips are powered: their diodes can be read.
static POWERED: AtomicBool = AtomicBool::new(false);
/// A temperature went over its limit: the chain stops and stays off until
/// it cools down.
static OVERHEAT: AtomicBool = AtomicBool::new(false);
/// A temperature is close to its limit.
static NEAR_LIMIT: AtomicBool = AtomicBool::new(false);
/// Where the fan holds the hottest die, in hundredths of °C.
static DIE_TARGET: AtomicI16 = AtomicI16::new(FAN_TARGET_DIE);
/// The fan's duty, percent.
static FAN_PCT: AtomicU8 = AtomicU8::new(0);
/// The fan does not turn: the chain stops and stays off until it does.
static FAN_STOPPED: AtomicBool = AtomicBool::new(false);
/// The dies' sensor answered when last read.
static DIE_SENSOR: AtomicBool = AtomicBool::new(false);
/// When a die's temperature was last read, or the chips powered.
static DIE_SEEN: Mutex<CriticalSectionRawMutex, Cell<Instant>> =
    Mutex::new(Cell::new(Instant::MIN));

/// When the chain task, which turns the supply off, last ran.
static CHAIN_SEEN: Mutex<CriticalSectionRawMutex, Cell<Instant>> =
    Mutex::new(Cell::new(Instant::MIN));

/// The chain task runs.
pub fn chain_seen() {
    CHAIN_SEEN.lock(|c| c.set(Instant::now()));
}

/// The chain task ran lately.
pub fn chain_alive() -> bool {
    CHAIN_SEEN.lock(Cell::get).elapsed() < MAX_CHAIN_SILENCE
}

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
    die_seen();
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

pub fn set_near_limit(near: bool) {
    NEAR_LIMIT.store(near, Ordering::Relaxed);
}

pub fn near_limit() -> bool {
    NEAR_LIMIT.load(Ordering::Relaxed)
}

pub fn set_die_target(centi: i16) {
    DIE_TARGET.store(centi, Ordering::Relaxed);
}

pub fn die_target() -> i16 {
    DIE_TARGET.load(Ordering::Relaxed)
}

pub fn set_fan_pct(pct: u8) {
    FAN_PCT.store(pct, Ordering::Relaxed);
}

pub fn fan_pct() -> u8 {
    FAN_PCT.load(Ordering::Relaxed)
}

pub fn set_fan_stopped(stopped: bool) {
    FAN_STOPPED.store(stopped, Ordering::Relaxed);
}

pub fn fan_stopped() -> bool {
    FAN_STOPPED.load(Ordering::Relaxed)
}

pub fn set_die_sensor(present: bool) {
    DIE_SENSOR.store(present, Ordering::Relaxed);
}

pub fn die_sensor() -> bool {
    DIE_SENSOR.load(Ordering::Relaxed)
}

/// A die's temperature was read.
pub fn die_seen() {
    DIE_SEEN.lock(|c| c.set(Instant::now()));
}

/// The chips are powered and no die's temperature came for too long.
pub fn blind() -> bool {
    powered() && DIE_SEEN.lock(Cell::get).elapsed() > MAX_BLIND
}
