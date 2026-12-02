//! Interface between a control board and its hashboards, over USB with
//! postcard-rpc.
//!
//! The control board powers a hashboard's chain up with
//! [`StartChainEndpoint`], then sends it work on [`JobTopic`]; the hashboard
//! sends back on [`ShareTopic`] each nonce its chips find at the ticket
//! difficulty, and answers [`GetStatusEndpoint`] with its telemetry.
//!
//! Hashes are in the byte order of the block header (the internal order,
//! the reverse of the order block explorers display).

#![cfg_attr(not(feature = "std"), no_std)]

use postcard_rpc::{TopicDirection, endpoints, topics};
use postcard_schema::Schema;
use serde::{Deserialize, Serialize};

/// The hashboard's design.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Board {
    /// The emberOne/00: twelve BM1362 in series, a TPS546D24A for their
    /// supply.
    EmberOne00,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Asic {
    Bm1362,
    Bm1366,
    Bm1368,
    Bm1370,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Info<'a> {
    /// The firmware's version.
    pub version: &'a str,
    pub board: Board,
    pub asic: Asic,
    /// The chips the board carries.
    pub asic_cnt: u8,
}

/// How to run the chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ChainConfig {
    /// The supply of the whole chain, mV.
    pub vdd_mv: u16,
    /// The hash frequency, MHz.
    pub freq_mhz: u16,
    /// The chips report the nonces of at least this difficulty (rounded down
    /// to a power of two).
    pub ticket_difficulty: u32,
    /// The version bits the chips roll.
    pub version_mask: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ChainError {
    /// The regulator did not come up.
    Power,
    /// No chip answered.
    NoChip,
    /// Fewer chips answered than the board carries.
    MissingChips { found: u8 },
    /// The serial line to the chips failed.
    Serial,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Status {
    /// The chain is running: powered, set up, taking jobs.
    pub hashing: bool,
    /// The chips found when the chain started.
    pub asic_cnt: u8,
    pub freq_mhz: u16,
    /// Input voltage, mV.
    pub vin_mv: u32,
    /// The chain's supply, mV.
    pub vdd_mv: u32,
    /// The chain's current, mA.
    pub idd_ma: u32,
    /// Board temperatures, in hundredths of °C: the left sensor, the right
    /// one and the chip diode it reads (`None` when not readable).
    pub temp_left: Option<i16>,
    pub temp_right: Option<i16>,
    pub temp_asic: Option<i16>,
    /// Jobs taken and nonces found since the chain started.
    pub jobs: u32,
    pub nonces: u32,
    /// Bytes the chain sent that did not make a response.
    pub rx_dropped: u32,
}

/// Work for the chips: they roll the nonce and the version bits of the
/// chain's mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Job {
    /// Chosen by the control board, given back with the shares.
    pub id: u32,
    pub version: u32,
    pub prev_hash: [u8; 32],
    pub merkle_root: [u8; 32],
    pub ntime: u32,
    pub nbits: u32,
    /// Drop the jobs sent before: their shares are no longer wanted.
    pub clean: bool,
}

/// A nonce a chip found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Share {
    pub job_id: u32,
    /// The job's version with the rolled bits.
    pub version: u32,
    pub nonce: u32,
    /// The chip that found it, from the first of the chain (`None` when its
    /// chips do not tell).
    pub chip: Option<u8>,
}

/// The chips found, or why the chain did not start.
pub type StartResult = Result<u8, ChainError>;

endpoints! {
    list = ENDPOINT_LIST;
    | EndpointTy            | RequestTy     | ResponseTy                | Path                          |
    | ----------            | ---------     | ----------                | ----                          |
    | GetUniqueIdEndpoint   | ()            | u64                       | "poststation/unique_id/get"   |
    | RebootToPicoBoot      | ()            | ()                        | "picoboot/reset"              |
    | GetInfoEndpoint       | ()            | Info<'a>                  | "nebula/info"                 |
    | StartChainEndpoint    | ChainConfig   | StartResult               | "nebula/chain/start"          |
    | StopChainEndpoint     | ()            | ()                        | "nebula/chain/stop"           |
    | GetStatusEndpoint     | ()            | Status                    | "nebula/status"               |
}

topics! {
    list = TOPICS_IN_LIST;
    direction = TopicDirection::ToServer;
    | TopicTy               | MessageTy     | Path              |
    | -------               | ---------     | ----              |
    | JobTopic              | Job           | "nebula/job"      |
}

topics! {
    list = TOPICS_OUT_LIST;
    direction = TopicDirection::ToClient;
    | TopicTy               | MessageTy     | Path              | Cfg   |
    | -------               | ---------     | ----              | ---   |
    | ShareTopic            | Share         | "nebula/share"    |       |
}
