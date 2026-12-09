//! The HashHammer 4x70 v2 with an RP2040 in its module's place, on
//! rp2040-rax ([`hashhammer::HashHammer`]): the RP2040 runs the hashboard
//! firmware, around it the chain of four BM1370 (the emberOne emulator's
//! chain model), the Forge Axe emulator's regulator and fan controller, and
//! the board's own I2C devices ([`devices`]); what a window shows of it
//! ([`view`], [`gui`]).

pub mod devices;
pub mod gui;
pub mod hashhammer;
pub mod view;
