//! The emberOne/00 hashboard on rp2040-rax ([`emberone::EmberOne`]): its
//! RP2040 runs the hashboard firmware, around it the chain of BM1362, its
//! own I2C devices ([`devices`]) and the common crate's; what a window shows
//! of it ([`view`], [`gui`]).

pub mod devices;
pub mod emberone;
pub mod gui;
pub mod view;
