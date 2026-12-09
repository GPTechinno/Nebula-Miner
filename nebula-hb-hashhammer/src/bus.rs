//! The board's I2C bus, shared by the chain and cooling tasks, and what its
//! lines tell of the board's supply.

use embassy_embedded_hal::shared_bus::asynch::i2c::I2cDevice;
use embassy_rp::{
    i2c::{Async, I2c},
    pac,
    peripherals::I2C1,
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use static_cell::StaticCell;

pub type Bus = I2c<'static, I2C1, Async>;
pub type BusMutex = Mutex<CriticalSectionRawMutex, Bus>;
/// One task's handle on the bus.
pub type BoardI2c = I2cDevice<'static, CriticalSectionRawMutex, Bus>;

/// The bus's SDA and SCL pins.
const LINES: u32 = (1 << 2) | (1 << 3);

static BUS: StaticCell<BusMutex> = StaticCell::new();

/// Shares `bus`; call once.
pub fn share(bus: Bus) -> &'static BusMutex {
    BUS.init(Mutex::new(bus))
}

pub fn device(bus: &'static BusMutex) -> BoardI2c {
    I2cDevice::new(bus)
}

/// The board's 3.3 V is up: both lines idle high on its pull-ups, the
/// RP2040's own being off.
pub async fn board_powered(bus: &'static BusMutex) -> bool {
    // no transfer under way
    let _idle = bus.lock().await;
    pac::SIO.gpio_in(0).read() & LINES == LINES
}
