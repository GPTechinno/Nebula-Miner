//! Interface between a control board and its hashboards, over USB with
//! postcard-rpc.
//!
//! The control board powers a hashboard's chain up with
//! [`StartChainEndpoint`], then sends it work on [`JobTopic`]; the hashboard
//! sends back on [`ShareTopic`] each nonce its chips find at the ticket
//! difficulty, and answers [`GetStatusEndpoint`] with its telemetry.
//!
//! The control board steers electrical power: [`SetPowerEndpoint`] gives a
//! hashboard what it may take, and the hashboard picks the supply, the
//! frequency and the fan's target that hash the most for it. It knows them
//! from a diagnosis of itself, on the control board's order
//! ([`StartDiagEndpoint`]): within what it is designed for
//! ([`GetEnvelopeEndpoint`]) it measures, where it stands, the settings its
//! chips hold. It keeps the points measured, which [`GetDiagEndpoint`] counts
//! and [`GetPointEndpoint`] reads. A hashboard that does not know these
//! endpoints answers with an unknown key error.
//!
//! Hashes are in the byte order of the block header (the internal order,
//! the reverse of the order block explorers display).

#![cfg_attr(not(feature = "std"), no_std)]

use postcard_rpc::{TopicDirection, endpoints, topics};
use postcard_schema::Schema;
use serde::{Deserialize, Serialize};

/// What a hashboard says of itself. The control board only shows it: a
/// hashboard runs its chain with its own settings unless told otherwise
/// (see [`ChainConfig`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Info<'a> {
    /// The firmware's version.
    pub version: &'a str,
    /// The board's name: `emberOne/00`.
    pub board: &'a str,
    /// Its chips' name: `BM1362`.
    pub asic: &'a str,
    /// The chips the board carries.
    pub asic_cnt: u8,
}

/// How to run the chain. The supply and the frequency are the board's own
/// unless given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ChainConfig {
    /// The supply of the whole chain, mV.
    pub vdd_mv: Option<u16>,
    /// The hash frequency, MHz.
    pub freq_mhz: Option<u16>,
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
    /// What the chain's regulator takes from the board's input, mW (`None`
    /// when the board does not tell). The fans and the logic come on top.
    pub power_mw: Option<u32>,
    /// Board temperatures, in hundredths of °C (`None` when not readable):
    /// two board sensors and the hottest chip diode read.
    pub temp_left: Option<i16>,
    pub temp_right: Option<i16>,
    pub temp_asic: Option<i16>,
    /// Jobs taken and nonces found since the chain started.
    pub jobs: u32,
    pub nonces: u32,
    /// Bytes the chain sent that did not make a response.
    pub rx_dropped: u32,
}

/// What a hashboard is designed for: where its diagnosis looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Envelope {
    pub freq_min_mhz: u16,
    pub freq_max_mhz: u16,
    pub vdd_min_mv: u16,
    pub vdd_max_mv: u16,
    /// The most its regulator may take, mW.
    pub power_max_mw: u32,
    /// What its chips hash at the highest frequency, GH/s.
    pub hashrate_max_ghs: u32,
}

/// What a chain runs at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Setting {
    /// The supply, mV.
    pub vdd_mv: u16,
    /// The hash frequency, MHz.
    pub freq_mhz: u16,
    /// Where the fan holds the hottest die, in hundredths of °C.
    pub die_target: i16,
}

/// What a hashboard measured at a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Point {
    pub setting: Setting,
    /// As [`Status::power_mw`].
    pub power_mw: u32,
    /// From the chips' counters of valid hashes, GH/s.
    pub hashrate_ghs: u32,
    /// The hottest die, in hundredths of °C.
    pub die_temp: i16,
    /// The fan's duty, percent.
    pub fan_pct: u8,
    /// The hashes the chips got wrong, per million.
    pub errors_ppm: u32,
}

/// A diagnosis: the board's envelope unless narrowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DiagConfig {
    pub freq_min_mhz: Option<u16>,
    pub freq_max_mhz: Option<u16>,
    pub power_max_mw: Option<u32>,
    /// Where the fan holds the hottest die, in hundredths of °C.
    pub die_target: Option<i16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DiagError {
    /// The chain runs, or a diagnosis does: stop it first.
    Busy,
    /// Nothing left between the limits asked and the board's.
    Range,
    /// The chain did not start.
    Chain(ChainError),
    /// The chips went off to protect themselves: a temperature over its
    /// limit, or no reading of it, or no fan.
    Unsafe,
    /// No setting that the chips hold.
    NoPoint,
    /// The results could not be kept.
    Storage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DiagState {
    /// The board has never been diagnosed.
    #[default]
    None,
    Running,
    /// The points are those of a whole diagnosis.
    Done,
    /// The points are those of a diagnosis cut short, the board having no
    /// whole one.
    Partial,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DiagStatus {
    pub state: DiagState,
    /// The board's diagnoses are numbered from 1.
    pub run: u32,
    /// The points [`GetPointEndpoint`] reads, from 0: the running
    /// diagnosis's, else the ones the board keeps. By rising frequency.
    pub points: u8,
    /// How long the diagnosis has run, s.
    pub elapsed_s: u32,
    /// What the running diagnosis tries.
    pub trying: Option<Setting>,
    /// Why the last diagnosis since the board started failed.
    pub error: Option<DiagError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum PowerError {
    /// The board has no diagnosis to choose its settings from.
    NoDiagnosis,
    /// Less than the board's lowest point takes, mW.
    TooLow { min_mw: u32 },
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
/// A diagnosis started, or why not. It goes on by itself.
pub type DiagResult = Result<(), DiagError>;
/// A point of the diagnosis, `None` past the last.
pub type PointResult = Option<Point>;
/// The most a hashboard may take, mW, as [`Status::power_mw`] counts it;
/// `None` for the board's own setting.
pub type PowerTarget = Option<u32>;
/// What the board expects at the power it was given.
pub type PowerResult = Result<Option<Point>, PowerError>;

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
    | GetEnvelopeEndpoint   | ()            | Envelope                  | "nebula/envelope"             |
    | StartDiagEndpoint     | DiagConfig    | DiagResult                | "nebula/diag/start"           |
    | GetDiagEndpoint       | ()            | DiagStatus                | "nebula/diag"                 |
    | GetPointEndpoint      | u8            | PointResult               | "nebula/diag/point"           |
    | SetPowerEndpoint      | PowerTarget   | PowerResult               | "nebula/power/set"            |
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
