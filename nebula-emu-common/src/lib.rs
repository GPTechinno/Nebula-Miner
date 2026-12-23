//! What the emulators share: the BM13xx chains on `bm13xx-model` ([`bm13xx`]), the
//! supply their chips need ([`silicon`]), the I2C devices several hashboards carry and what a board's own devices are built
//! on ([`devices`]), an SK6812 read from its pin ([`ws2812`]), a firmware's
//! defmt logs ([`logs`]), real-time pacing ([`pace`]), and what the windows
//! draw with ([`gui`], [`view`]).

pub mod bm13xx;
pub mod devices;
pub mod gui;
pub mod logs;
pub mod pace;
pub mod silicon;
pub mod view;
pub mod ws2812;
