//! What the miner is doing, for the display: the network, the pool session and the hashboards.
//! The tasks that know update it, each update wakes the display, which draws a copy of it.

use core::cell::RefCell;

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use heapless::String;

use crate::config::MAX_BOARDS;

/// Where the pool session is.
#[derive(Clone, Copy, PartialEq)]
pub enum PoolState {
    /// The network has no address yet.
    Waiting,
    /// Looking up the pool's address.
    Resolving,
    /// Opening the TCP connection.
    Connecting,
    /// Connected, configuring the session, subscribing and authorizing.
    Subscribing,
    Authorized,
    /// The session failed; another try comes a few seconds later.
    Failed(PoolError),
}

#[derive(Clone, Copy, PartialEq)]
pub enum PoolError {
    Dns,
    Connect,
    /// The connection dropped or the pool's messages were refused.
    Session,
}

/// A hashboard's state.
#[derive(Clone, Copy, PartialEq)]
pub enum BoardState {
    /// On the USB, its description not read yet.
    Attached,
    /// Its chain being powered and set up.
    Starting,
    /// It diagnoses itself.
    Diagnosing,
    Hashing,
    /// Its chain did not start; another try comes later.
    Failed(ChainFault),
    /// Its chain stopped.
    Stopped,
    /// It did not answer a request in time.
    Silent,
}

/// Why a chain did not start.
#[derive(Clone, Copy, PartialEq)]
pub enum ChainFault {
    Power,
    NoChip,
    MissingChips(u8),
    Serial,
}

/// A hashboard on the USB.
#[derive(Clone, PartialEq)]
pub struct Board {
    pub state: BoardState,
    /// Its design, as it names it: `emberOne/00`.
    pub name: String<32>,
    /// Its chips, as it names them: `BM1362`.
    pub asic: String<16>,
    /// The chips it carries, or that answered once the chain runs.
    pub chips: u8,
    pub firmware: String<16>,
    /// From its nonces since the chain started, GH/s.
    pub ghs: f32,
    /// The chips' temperature, °C.
    pub temp_c: Option<f32>,
    /// Its supply's input, V.
    pub vin: Option<f32>,
}

impl Board {
    const fn new() -> Self {
        Self {
            state: BoardState::Attached,
            name: String::new(),
            asic: String::new(),
            chips: 0,
            firmware: String::new(),
            ghs: 0.0,
            temp_c: None,
            vin: None,
        }
    }
}

/// Everything the display shows.
#[derive(Clone, PartialEq)]
pub struct Status {
    pub link: bool,
    /// The address and its prefix length.
    pub address: Option<([u8; 4], u8)>,
    pub gateway: Option<[u8; 4]>,
    pub mac: [u8; 6],
    pub pool: PoolState,
    pub difficulty: f64,
    /// Work notifications from the pool.
    pub jobs: u32,
    /// Shares since boot, over every session.
    pub accepted: u64,
    pub rejected: u64,
    /// The highest difficulty of the nonces the boards found.
    pub best: f64,
    pub boards: [Option<Board>; MAX_BOARDS],
}

impl Status {
    const fn new() -> Self {
        Self {
            link: false,
            address: None,
            gateway: None,
            mac: [0; 6],
            pool: PoolState::Waiting,
            difficulty: 0.0,
            jobs: 0,
            accepted: 0,
            rejected: 0,
            best: 0.0,
            boards: [const { None }; MAX_BOARDS],
        }
    }

    /// The boards' hashrates added up, GH/s.
    pub fn total_ghs(&self) -> f32 {
        // from +0.0: `sum` of no float is -0.0, shown as "-0.00"
        self.boards
            .iter()
            .flatten()
            .fold(0.0, |total, b| total + b.ghs)
    }
}

/// The shares of the sessions before the current one, and the current one's.
struct Shares {
    before: (u64, u64),
    session: (u64, u64),
}

static STATUS: Mutex<CriticalSectionRawMutex, RefCell<(Status, Shares)>> =
    Mutex::new(RefCell::new((
        Status::new(),
        Shares {
            before: (0, 0),
            session: (0, 0),
        },
    )));

/// Something changed since the display last looked.
pub static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

fn update(f: impl FnOnce(&mut Status, &mut Shares)) {
    STATUS.lock(|s| {
        let (status, shares) = &mut *s.borrow_mut();
        f(status, shares);
    });
    CHANGED.signal(());
}

/// A copy of the status.
pub fn snapshot() -> Status {
    STATUS.lock(|s| s.borrow().0.clone())
}

pub fn set_mac(mac: [u8; 6]) {
    update(|s, _| s.mac = mac);
}

pub fn set_network(link: bool, address: Option<([u8; 4], u8)>, gateway: Option<[u8; 4]>) {
    let unchanged = STATUS.lock(|s| {
        let s = &s.borrow().0;
        s.link == link && s.address == address && s.gateway == gateway
    });
    if !unchanged {
        update(|s, _| {
            s.link = link;
            s.address = address;
            s.gateway = gateway;
        });
    }
}

pub fn set_pool(state: PoolState) {
    update(|s, shares| {
        s.pool = state;
        // a new session counts its shares from zero
        if matches!(state, PoolState::Connecting) {
            shares.before.0 += shares.session.0;
            shares.before.1 += shares.session.1;
            shares.session = (0, 0);
        }
    });
}

pub fn set_difficulty(difficulty: f64) {
    update(|s, _| s.difficulty = difficulty);
}

pub fn job_received() {
    update(|s, _| s.jobs = s.jobs.wrapping_add(1));
}

/// The current session's share counts, as the pool's answers give them.
pub fn set_shares(accepted: u64, rejected: u64) {
    update(|s, shares| {
        shares.session = (accepted, rejected);
        s.accepted = shares.before.0 + accepted;
        s.rejected = shares.before.1 + rejected;
    });
}

/// A nonce of that difficulty was found.
pub fn nonce_found(difficulty: f64) {
    let better = STATUS.lock(|s| difficulty > s.borrow().0.best);
    if better {
        update(|s, _| s.best = s.best.max(difficulty));
    }
}

/// Changes the board of `slot`, put there if there was none.
pub fn board(slot: usize, f: impl FnOnce(&mut Board)) {
    update(|s, _| f(s.boards[slot].get_or_insert_with(Board::new)));
}

/// The board of `slot` went away.
pub fn board_gone(slot: usize) {
    update(|s, _| s.boards[slot] = None);
}
