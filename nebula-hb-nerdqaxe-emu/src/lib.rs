//! The NerdQAxe++ with a Pico in its display module's place, on rp2040-rax
//! ([`nerdqaxe::NerdQAxe`]): the RP2040 runs the hashboard firmware, around
//! it the chain of four BM1370 (the emberOne emulator's chain model), the
//! Forge Axe emulator's regulator and fan controller, the emberOne
//! emulator's TMP1075, and the board's supplies ([`devices`]); what a window
//! shows of it ([`view`], [`gui`]).

pub mod devices;
pub mod gui;
pub mod nerdqaxe;
pub mod view;
