//! The board's I2C bus, shared by the chain and cooling tasks, and what its
//! lines tell of the board's supply.

use embassy_embedded_hal::shared_bus::{I2cDeviceError, asynch::i2c::I2cDevice};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embedded_hal_async::i2c::ErrorType;

use crate::Module;

pub type BusMutex<M> = Mutex<CriticalSectionRawMutex, <M as Module>::I2c>;
/// One task's handle on the bus.
pub type BoardI2c<M> = I2cDevice<'static, CriticalSectionRawMutex, <M as Module>::I2c>;
pub type BusError<M> = I2cDeviceError<<<M as Module>::I2c as ErrorType>::Error>;

pub fn device<M: Module>(bus: &'static BusMutex<M>) -> BoardI2c<M> {
    I2cDevice::new(bus)
}

/// The board's 3.3 V is up: both lines idle high on its pull-ups, the
/// module having none.
pub async fn board_powered<M: Module>(bus: &'static BusMutex<M>) -> bool {
    // no transfer under way
    let _idle = bus.lock().await;
    M::bus_lines_high()
}
