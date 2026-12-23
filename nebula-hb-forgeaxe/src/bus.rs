//! The board's I2C bus, shared by the chain, cooling and supervisor tasks.

use embassy_embedded_hal::shared_bus::asynch::i2c::I2cDevice;
use embassy_rp::{
    i2c::{Async, I2c},
    peripherals::I2C1,
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embedded_hal_async::i2c::I2c as _;
use static_cell::StaticCell;

pub type Bus = I2c<'static, I2C1, Async>;
pub type BusMutex = Mutex<CriticalSectionRawMutex, Bus>;
/// One task's handle on the bus.
pub type BoardI2c = I2cDevice<'static, CriticalSectionRawMutex, Bus>;

static BUS: StaticCell<BusMutex> = StaticCell::new();

/// Shares `bus`; call once.
pub fn share(bus: Bus) -> &'static BusMutex {
    BUS.init(Mutex::new(bus))
}

pub fn device(bus: &'static BusMutex) -> BoardI2c {
    I2cDevice::new(bus)
}

/// Logs the addresses that answer on the bus.
pub async fn log_scan(bus: &'static BusMutex) {
    let mut dev = device(bus);
    let mut found = [0u8; 32];
    let mut n = 0;
    for addr in 0x08..0x78u8 {
        if dev.read(addr, &mut [0u8]).await.is_ok() && n < found.len() {
            found[n] = addr;
            n += 1;
        }
    }
    defmt::info!("I2C devices: {=[u8]:#04x}", found[..n]);
}
