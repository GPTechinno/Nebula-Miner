//! A hashboard's diagnosis of itself, without I/O.
//!
//! For each frequency, one supply makes the most right hashes for a joule:
//! those settings make the best hashrate for each power, the board's
//! [`Curve`]. The diagnosis walks along them ([`search`]), judging
//! each setting by the chips' own hash counters ([`judge`]), and keeps what it
//! measured in the board's flash ([`store`]). A board given an electrical power
//! then takes its setting from the curve ([`curve`]).

#![cfg_attr(not(test), no_std)]

pub mod curve;
pub mod judge;
pub mod search;
pub mod store;
pub mod trial;

pub use curve::Curve;
pub use judge::{Counts, Judged, Verdict};
pub use search::{Order, Plan, Search};
pub use trial::Trial;

/// The most points a diagnosis measures.
pub const MAX_POINTS: usize = 24;
