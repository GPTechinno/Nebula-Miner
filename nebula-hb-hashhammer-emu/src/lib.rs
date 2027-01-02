//! The HashHammer (4x70 v2, 4x70 v3, 8x70 v3) with an RP2040 in its module's place, on
//! rp2040-rax ([`hashhammer::HashHammer`]): the RP2040 runs the hashboard
//! firmware, around it the chain of four or eight BM1370, its own I2C devices
//! ([`devices`]) and the common crate's; what a window shows of it
//! ([`view`], [`gui`]).

pub mod devices;
pub mod gui;
pub mod hashhammer;
pub mod view;
