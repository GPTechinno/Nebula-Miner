//! What the firmware is built with: the pool (from the environment at build
//! time) and how the hashboards run.

use nebula_hicd::ChainConfig;

const fn or(value: Option<&'static str>, default: &'static str) -> &'static str {
    match value {
        Some(v) => v,
        None => default,
    }
}

const fn parse_u32(s: &str) -> u32 {
    let b = s.as_bytes();
    let mut v: u32 = 0;
    let mut i = 0;
    while i < b.len() {
        v = v * 10 + (b[i] - b'0') as u32;
        i += 1;
    }
    v
}

const fn parse_u16(s: &str) -> u16 {
    let b = s.as_bytes();
    let mut v: u16 = 0;
    let mut i = 0;
    while i < b.len() {
        v = v * 10 + (b[i] - b'0') as u16;
        i += 1;
    }
    v
}

pub const POOL_HOST: &str = or(option_env!("POOL_HOST"), "public-pool.io");
pub const POOL_PORT: u16 = parse_u16(or(option_env!("POOL_PORT"), "21496"));

/// The HSE's frequency, Hz: the ST-LINK's MCO, 8 MHz unless its firmware was
/// set to another (6.25 MHz on some boards).
pub const HSE_HZ: u32 = parse_u32(or(option_env!("HSE_HZ"), "8000000"));
const _: () = assert!(
    HSE_HZ == 8_000_000 || HSE_HZ == 6_250_000,
    "HSE_HZ: 8000000 or 6250000"
);
/// The pool's user: usually a payout address and a worker name.
pub const POOL_USER: &str = or(option_env!("POOL_USER"), "nebula");
pub const POOL_PASS: &str = or(option_env!("POOL_PASS"), "x");

/// The version bits asked of the pool (BIP 320).
pub const VERSION_MASK: u32 = 0x1fff_e000;

/// The hashboards' chains: an emberOne/00 at 0.35 V per chip, 525 MHz.
pub const fn chain_config(version_mask: u32) -> ChainConfig {
    ChainConfig {
        vdd_mv: 4200,
        freq_mhz: 525,
        ticket_difficulty: 256,
        version_mask,
    }
}

/// Hashboards driven at once: a seven-port hub, two host channels each.
pub const MAX_BOARDS: usize = 7;
/// A new job for each board this often, ms (a chain of twelve BM1362 rolling
/// 16 version bits takes about 85 s to go through one).
pub const JOB_INTERVAL_MS: u64 = 30_000;
