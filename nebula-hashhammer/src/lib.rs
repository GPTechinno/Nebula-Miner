//! The HashHammer (4x70 v2, 4x70 v3, 8x70 v3) as a Nebula hashboard: its four
//! or eight BM1370 in parallel, their supply, cooling and sensors, driven from
//! the board's 40-pin module connector (J200) by whatever chip sits there. It
//! finds which board it is on by itself. A firmware gives this crate
//! its chip's peripherals ([`Module`]), runs [`chain::run`] and
//! [`cooling::run`] as two tasks, and carries `nebula-hicd` between the
//! control board and [`host`].

#![no_std]

pub mod board;
pub mod bus;
pub mod chain;
pub mod cooling;
pub mod dies;
pub mod dies_v3;
pub mod diodes;
pub mod expander;
pub mod host;
pub mod link;
pub mod module;
pub mod power;
pub mod status;

pub mod uart;

pub use module::Module;
