//! The Braiins Forge Axe on rp2350-rax ([`forgeaxe::ForgeAxe`]): its RP2350B
//! runs the hashboard firmware, around it the chain of four BM1370 (the
//! emberOne emulator's chain model) and the board's I2C devices
//! ([`devices`]); what a window shows of it ([`view`], [`gui`]).

pub mod devices;
pub mod forgeaxe;
pub mod gui;
pub mod view;
