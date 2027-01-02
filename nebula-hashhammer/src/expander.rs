//! The I/O expander, a TCA9535 (the TCA9555's registers, without pull-ups),
//! through `pca9555`: its pins, split between the tasks that drive them.
//! It forgets its configuration with the board's supply, and keeps it when
//! the module restarts, so each output is configured again at each connection
//! to the board; its inputs are inputs from reset on.

use pca9555::{Pca9555, Pin, mode};

use crate::{
    Module,
    bus::{BoardI2c, BusError},
};

pub type Expander<M> = Pca9555<BoardI2c<M>>;
pub type Input<M> = Pin<'static, mode::Input, BoardI2c<M>>;
type Driven<M> = Pin<'static, mode::Output, BoardI2c<M>>;

// the fields are read through Debug, in the logs
#[allow(dead_code)]
#[derive(Debug)]
pub enum Error<E> {
    Bus(pca9555::Error<E>),
    /// Not configured since the board's connection.
    Unset,
    /// A configuration failed, and the driver kept the pin.
    Lost,
}

enum State<M: Module> {
    Fresh(Input<M>),
    Driven(Driven<M>),
    Lost,
}

/// An output of the expander, and the level it rests at; on a board where the
/// pin is an input, it is read instead and never configured.
pub struct Output<M: Module> {
    state: State<M>,
    rest_high: bool,
}

impl<M: Module> Output<M> {
    pub fn new(pin: Input<M>, rest_high: bool) -> Self {
        Self {
            state: State::Fresh(pin),
            rest_high,
        }
    }

    /// Drives it at its resting level, the level written before the
    /// direction.
    pub async fn configure(&mut self) -> Result<(), Error<BusError<M>>> {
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

    /// The level the board puts on it, for a pin it drives.
    pub async fn is_high(&mut self) -> Result<bool, Error<BusError<M>>> {
        match &mut self.state {
            State::Fresh(pin) => pin.is_high().await.map_err(Error::Bus),
            State::Driven(_) | State::Lost => Err(Error::Lost),
        }
    }

    pub async fn set(&mut self, high: bool) -> Result<(), Error<BusError<M>>> {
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
pub fn restart<M: Module>(e: Error<BusError<M>>) -> ! {
    defmt::error!(
        "expander pin lost ({}): restarting",
        defmt::Debug2Format(&e)
    );
    M::restart()
}
