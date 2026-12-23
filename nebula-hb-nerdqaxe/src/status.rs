//! The board's [`Status`], kept up to date by the chain and cooling tasks,
//! and the state they share.

use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use nebula_hicd::Status;

use crate::board::ASIC_CNT;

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

/// Each die's temperature as last read, in hundredths of °C.
static DIES: Mutex<CriticalSectionRawMutex, Cell<[Option<i16>; ASIC_CNT]>> =
    Mutex::new(Cell::new([None; ASIC_CNT]));
/// The regulator's own temperature, in hundredths of °C.
static VRM: Mutex<CriticalSectionRawMutex, Cell<Option<i16>>> = Mutex::new(Cell::new(None));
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

pub fn dies() -> [Option<i16>; ASIC_CNT] {
    DIES.lock(Cell::get)
}

pub fn set_die(chip: usize, temp: Option<i16>) {
    DIES.lock(|c| {
        let mut dies = c.get();
        if let Some(d) = dies.get_mut(chip) {
            *d = temp;
        }
        c.set(dies);
    });
}

/// The dies are no longer read: the chips are off.
pub fn clear_dies() {
    DIES.lock(|c| c.set([None; ASIC_CNT]));
}

pub fn vrm() -> Option<i16> {
    VRM.lock(Cell::get)
}

pub fn set_vrm(temp: Option<i16>) {
    VRM.lock(|c| c.set(temp));
}

pub fn set_overheat(hot: bool) {
    OVERHEAT.store(hot, Ordering::Relaxed);
}

pub fn overheat() -> bool {
    OVERHEAT.load(Ordering::Relaxed)
}
