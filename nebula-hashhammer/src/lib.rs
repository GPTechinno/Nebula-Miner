//! The HashHammer 4x70 v2 as a Nebula hashboard: four BM1370 in parallel,
//! their supply, cooling and sensors, driven from the board's 40-pin module
//! connector (J200) by whatever chip sits there. A firmware gives this crate
//! its chip's peripherals ([`Module`]), runs [`chain::run`] and
//! [`cooling::run`] as two tasks, and carries `nebula-hicd` between the
//! control board and [`host`].

#![no_std]

pub mod board;
pub mod bus;
pub mod chain;
pub mod cooling;
pub mod diodes;
pub mod expander;
pub mod host;
pub mod link;
pub mod module;
pub mod power;
pub mod status;
pub mod uart;

pub use module::Module;
