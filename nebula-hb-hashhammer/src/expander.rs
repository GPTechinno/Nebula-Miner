//! The I/O expander, a TCA9535 (the TCA9555's registers, without pull-ups),
//! through `pca9555`: its pins, split between the tasks that drive them.
//! It forgets its configuration with the board's supply, so each output is
//! configured again at each connection to the board; its inputs are inputs
//! from reset on.

use pca9555::{Pca9555, Pin, mode};

use crate::bus::BoardI2c;

pub type Expander = Pca9555<BoardI2c>;
pub type Input = Pin<'static, mode::Input, BoardI2c>;
type Driven = Pin<'static, mode::Output, BoardI2c>;
type BusError = <BoardI2c as embedded_hal_async::i2c::ErrorType>::Error;

// the fields are read through Debug, in the logs
#[allow(dead_code)]
#[derive(Debug)]
pub enum Error {
    Bus(pca9555::Error<BusError>),
    /// Not configured since the board's connection.
    Unset,
    /// A configuration failed, and the driver kept the pin.
    Lost,
}

enum State {
    Fresh(Input),
    Driven(Driven),
    Lost,
}

/// An output of the expander, and the level it rests at.
pub struct Output {
    state: State,
    rest_high: bool,
}

impl Output {
    pub fn new(pin: Input, rest_high: bool) -> Self {
        Self {
            state: State::Fresh(pin),
            rest_high,
        }
    }

    /// Drives it at its resting level, the level written before the
    /// direction.
    pub async fn configure(&mut self) -> Result<(), Error> {
        let driven = match core::mem::replace(&mut self.state, State::Lost) {
            State::Fresh(pin) if self.rest_high => pin.into_output_high().await,
            State::Fresh(pin) => pin.into_output().await,
            State::Driven(pin) if self.rest_high => pin.into_output_high().await,
            State::Driven(pin) => pin.into_output().await,
            State::Lost => return Err(Error::Lost),
        };
        self.state = State::Driven(driven.map_err(Error::Bus)?);
        Ok(())
    }

    pub async fn set(&mut self, high: bool) -> Result<(), Error> {
        let State::Driven(pin) = &mut self.state else {
            return Err(Error::Unset);
        };
        if high {
            pin.set_high().await
        } else {
            pin.set_low().await
        }
        .map_err(Error::Bus)
    }
}

/// A configuration failed: the driver kept the pin, which only a restart
/// gives back.
pub fn restart(e: Error) -> ! {
    defmt::error!(
        "expander pin lost ({}): restarting",
        defmt::Debug2Format(&e)
    );
    cortex_m::peripheral::SCB::sys_reset()
}
