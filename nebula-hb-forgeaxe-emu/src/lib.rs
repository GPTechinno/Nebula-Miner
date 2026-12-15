//! The Braiins Forge Axe on rp2350-rax ([`forgeaxe::ForgeAxe`]): its RP2350B
//! runs the hashboard firmware, around it the chain of four BM1370, its own
//! I2C devices ([`devices`]) and the common crate's; what a window shows of
//! it ([`view`], [`gui`]).

pub mod devices;
pub mod forgeaxe;
pub mod gui;
pub mod view;
