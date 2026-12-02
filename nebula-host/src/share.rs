//! A share's block header, hash and difficulty.

use nebula_hicd::Job;
use sha2::{Digest, Sha256};

/// The block header of `job` with `version` and `nonce`.
pub fn header(job: &Job, version: u32, nonce: u32) -> [u8; 80] {
    let mut h = [0u8; 80];
    h[0..4].copy_from_slice(&version.to_le_bytes());
    h[4..36].copy_from_slice(&job.prev_hash);
    h[36..68].copy_from_slice(&job.merkle_root);
    h[68..72].copy_from_slice(&job.ntime.to_le_bytes());
    h[72..76].copy_from_slice(&job.nbits.to_le_bytes());
    h[76..80].copy_from_slice(&nonce.to_le_bytes());
    h
}

/// The header's double SHA-256, in internal order.
pub fn hash(header: &[u8; 80]) -> [u8; 32] {
    Sha256::digest(Sha256::digest(header)).into()
}

const fn pow2(n: u32) -> f64 {
    let mut v = 1.0;
    let mut i = 0;
    while i < n {
        v *= 2.0;
        i += 1;
    }
    v
}

/// The difficulty 1 target, 0xffff × 2^208.
const DIFF1: f64 = 65535.0 * pow2(208);

/// The difficulty `hash` meets (the hash read as a little-endian number).
pub fn difficulty(hash: &[u8; 32]) -> f64 {
    let value = hash
        .iter()
        .rev()
        .fold(0.0, |v, &b| v * 256.0 + f64::from(b));
    if value == 0.0 {
        f64::INFINITY
    } else {
        DIFF1 / value
    }
}

/// The difficulty of `nonce` with `version` on `job`.
pub fn share_difficulty(job: &Job, version: u32, nonce: u32) -> f64 {
    difficulty(&hash(&header(job, version, nonce)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The genesis block.
    fn genesis() -> Job {
        let mut merkle_root = [0u8; 32];
        // in header order (displayed reversed, 4a5e1e4b...)
        let hex = "3ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa4b1e5e4a";
        for (i, b) in merkle_root.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
        }
        Job {
            id: 0,
            version: 1,
            prev_hash: [0; 32],
            merkle_root,
            ntime: 1_231_006_505,
            nbits: 0x1d00_ffff,
            clean: false,
        }
    }

    #[test]
    fn the_genesis_block_meets_difficulty_one() {
        let job = genesis();
        let d = share_difficulty(&job, 1, 2_083_236_893);
        assert!((2536.0..2537.0).contains(&d), "{d}");
        assert!(share_difficulty(&job, 1, 2_083_236_894) < 1.0);
    }
}
