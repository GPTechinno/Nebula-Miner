//! The board's side of the module connector: SEL hands the board's bus to
//! this module, the boards' token ring selects this board on it, and
//! VLS_OE lets the level shifter drive the chips' serial line and reset.

use core::convert::Infallible;

use embassy_time::Timer;
use embedded_hal::digital::OutputPin;

use crate::{
    board::{TOKEN_HALF_PERIOD, TOKEN_RING_CLEAR},
    module::drive,
};

pub struct Link<O> {
    sel: O,
    vls_oe: O,
    sr_clk: O,
    sr_dat: O,
}

impl<O: OutputPin<Error = Infallible>> Link<O> {
    /// Every line low: nothing drives the board.
    pub fn new(sel: O, vls_oe: O, sr_clk: O, sr_dat: O) -> Self {
        let mut link = Self {
            sel,
            vls_oe,
            sr_clk,
            sr_dat,
        };
        link.release();
        link
    }

    async fn clock(&mut self) {
        drive(&mut self.sr_clk, true);
        Timer::after(TOKEN_HALF_PERIOD).await;
        drive(&mut self.sr_clk, false);
        Timer::after(TOKEN_HALF_PERIOD).await;
    }

    /// Takes the board's bus and selects the board on it: SEL high, the
    /// ring emptied, then a token clocked in, which this board, the first,
    /// keeps. The serial line stays off.
    pub async fn connect(&mut self) {
        self.serial(false);
        drive(&mut self.sel, true);
        drive(&mut self.sr_dat, false);
        for _ in 0..TOKEN_RING_CLEAR {
            self.clock().await;
        }
        drive(&mut self.sr_dat, true);
        Timer::after(TOKEN_HALF_PERIOD).await;
        self.clock().await;
        drive(&mut self.sr_dat, false);
    }

    /// Every line low, for a board without supply.
    pub fn release(&mut self) {
        self.serial(false);
        drive(&mut self.sel, false);
        drive(&mut self.sr_clk, false);
        drive(&mut self.sr_dat, false);
    }

    /// The level shifter drives the chips' serial line and reset, or not.
    pub fn serial(&mut self, on: bool) {
        drive(&mut self.vls_oe, on);
    }
}
