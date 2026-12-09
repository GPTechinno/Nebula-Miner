//! The board's side of the module connector: SEL hands the board's bus to
//! this module, the boards' token ring selects this board on it, and
//! VLS_OE lets the level shifter drive the chips' serial line and reset.

use embassy_rp::gpio::Output;
use embassy_time::Timer;

use crate::board::{TOKEN_HALF_PERIOD, TOKEN_RING_CLEAR};

pub struct Link {
    sel: Output<'static>,
    vls_oe: Output<'static>,
    sr_clk: Output<'static>,
    sr_dat: Output<'static>,
}

impl Link {
    /// Every line low: nothing drives the board.
    pub fn new(
        sel: Output<'static>,
        vls_oe: Output<'static>,
        sr_clk: Output<'static>,
        sr_dat: Output<'static>,
    ) -> Self {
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
        self.sr_clk.set_high();
        Timer::after(TOKEN_HALF_PERIOD).await;
        self.sr_clk.set_low();
        Timer::after(TOKEN_HALF_PERIOD).await;
    }

    /// Takes the board's bus and selects the board on it: SEL high, the
    /// ring emptied, then a token clocked in, which this board, the first,
    /// keeps. The serial line stays off.
    pub async fn connect(&mut self) {
        self.vls_oe.set_low();
        self.sel.set_high();
        self.sr_dat.set_low();
        for _ in 0..TOKEN_RING_CLEAR {
            self.clock().await;
        }
        self.sr_dat.set_high();
        Timer::after(TOKEN_HALF_PERIOD).await;
        self.clock().await;
        self.sr_dat.set_low();
    }

    /// Every line low, for a board without supply.
    pub fn release(&mut self) {
        self.vls_oe.set_low();
        self.sel.set_low();
        self.sr_clk.set_low();
        self.sr_dat.set_low();
    }

    /// The level shifter drives the chips' serial line and reset, or not.
    pub fn serial(&mut self, on: bool) {
        if on {
            self.vls_oe.set_high();
        } else {
            self.vls_oe.set_low();
        }
    }
}
