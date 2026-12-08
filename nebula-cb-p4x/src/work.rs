//! What the pool task and the hashboard tasks share: the jobs rolled from
//! the pool's work, the shares to submit, the pool's state.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
};
use heapless::{String, Vec};

use crate::config::VERSION_MASK;

/// A job from the pool's work, with its own extranonce2.
#[derive(Clone)]
pub struct MiningJob {
    pub job_id: String<32>,
    pub extranonce2: Vec<u8, 8>,
    pub version: u32,
    /// In the block header's byte order.
    pub prev_hash: [u8; 32],
    pub merkle_root: [u8; 32],
    pub ntime: u32,
    pub nbits: u32,
    /// The pool's difficulty when the work came.
    pub difficulty: f64,
    /// The [`EPOCH`] it was rolled in.
    pub epoch: u32,
}

/// A share for the pool.
pub struct PoolShare {
    pub job_id: String<32>,
    pub extranonce2: Vec<u8, 8>,
    pub ntime: u32,
    pub nonce: u32,
    pub version_bits: u32,
}

/// Jobs ready for the boards, rolled ahead by the pool task.
pub static JOBS: Channel<CriticalSectionRawMutex, MiningJob, 8> = Channel::new();
/// Shares for the pool.
pub static SHARES: Channel<CriticalSectionRawMutex, PoolShare, 16> = Channel::new();
/// Moves on each time the pool drops its earlier work (a new block): the
/// boards then take a job of the new epoch at once.
pub static EPOCH: AtomicU32 = AtomicU32::new(0);
/// The version bits the pool lets the boards roll.
pub static MASK: AtomicU32 = AtomicU32::new(VERSION_MASK);
/// The pool session is authorized.
pub static POOL_UP: AtomicBool = AtomicBool::new(false);
/// The pool's current difficulty.
pub static DIFFICULTY: Mutex<CriticalSectionRawMutex, core::cell::Cell<f64>> =
    Mutex::new(core::cell::Cell::new(0.0));

/// Hashboards running.
pub static BOARDS_HASHING: AtomicU32 = AtomicU32::new(0);

pub fn epoch() -> u32 {
    EPOCH.load(Ordering::Relaxed)
}

pub fn mask() -> u32 {
    MASK.load(Ordering::Relaxed)
}
