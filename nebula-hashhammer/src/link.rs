//! The board's side of the module connector: SEL hands the board's bus to
//! this module, the boards' token ring selects this board on it, and the
//! chips' reset; on a v2, VLS_OE lets the level shifter drive the chips'
//! serial line and reset.

use core::convert::Infallible;

use embassy_time::Timer;
use embedded_hal::digital::OutputPin;

use crate::{
    board::{Model, TOKEN_HALF_PERIOD, TOKEN_RING_CLEAR},
    module::drive,
};

/// The module's outputs on the connector.
pub struct Lines<O> {
    pub sel: O,
    pub sr_clk: O,
    pub sr_dat: O,
    /// BI, the chain's busy input, on a v3: kept low.
    pub busy: O,
    /// The chips' reset on a v2, active low.
    pub reset_v2: O,
    /// VLS_OE on a v2, the chips' reset on a v3, active low.
    pub oe_v2_reset_v3: O,
}

pub struct Link<O> {
    lines: Lines<O>,
    v3: bool,
}

impl<O: OutputPin<Error = Infallible>> Link<O> {
    /// Every line low: nothing drives the board.
    pub fn new(lines: Lines<O>) -> Self {
        let mut link = Self { lines, v3: false };
        drive(&mut link.lines.busy, false);
        link.release();
        link
    }

    /// The board on the connector, known once it is connected.
    pub fn set_model(&mut self, model: Model) {
        self.v3 = model.is_v3();
    }

    async fn clock(&mut self) {
        drive(&mut self.lines.sr_clk, true);
        Timer::after(TOKEN_HALF_PERIOD).await;
        drive(&mut self.lines.sr_clk, false);
        Timer::after(TOKEN_HALF_PERIOD).await;
    }

    /// Takes the board's bus and selects the board on it: SEL high, the
    /// ring emptied, then a token clocked in, which this board, the first,
    /// keeps. The chips stay in reset, a v2's serial line off.
    pub async fn connect(&mut self) {
        self.reset_low();
        drive(&mut self.lines.sel, true);
        drive(&mut self.lines.sr_dat, false);
        for _ in 0..TOKEN_RING_CLEAR {
            self.clock().await;
        }
        drive(&mut self.lines.sr_dat, true);
        Timer::after(TOKEN_HALF_PERIOD).await;
        self.clock().await;
        drive(&mut self.lines.sr_dat, false);
    }

    /// Every line low, for a board without supply.
    pub fn release(&mut self) {
        self.reset_low();
        drive(&mut self.lines.sel, false);
        drive(&mut self.lines.sr_clk, false);
        drive(&mut self.lines.sr_dat, false);
    }

    /// The chips in reset, whichever the board, a v2's serial line off
    /// first.
    pub fn reset_low(&mut self) {
        drive(&mut self.lines.oe_v2_reset_v3, false);
        drive(&mut self.lines.reset_v2, false);
    }

    /// The chips' supplies are up: a v2's level shifter drives their serial
    /// line and reset. A v3's always does.
    pub fn serial_on(&mut self) {
        if !self.v3 {
            drive(&mut self.lines.oe_v2_reset_v3, true);
        }
    }

    /// The chips' reset, active low.
    pub fn reset(&mut self) -> &mut O {
        if self.v3 {
            &mut self.lines.oe_v2_reset_v3
        } else {
            &mut self.lines.reset_v2
        }
    }
}
