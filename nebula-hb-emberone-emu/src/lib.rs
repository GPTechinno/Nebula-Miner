//! The emberOne/00 hashboard on rp2040-rax ([`emberone::EmberOne`]): its
//! RP2040 runs the hashboard firmware, around it the chain of BM1362
//! ([`bm13xx`]), the regulator and the temperature sensors ([`devices`]), its
//! LED ([`ws2812`]); and what the emulators' windows share ([`gui`], [`view`],
//! [`logs`], [`pace`]).

pub mod bm13xx;
pub mod devices;
pub mod emberone;
pub mod gui;
pub mod logs;
pub mod pace;
pub mod view;
pub mod ws2812;
