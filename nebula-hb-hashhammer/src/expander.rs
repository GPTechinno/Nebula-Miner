//! The I/O expander (TCA9535): its outputs, of which the chain and cooling
//! tasks each change a part, and its inputs.

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embedded_hal_async::i2c::I2c;

use crate::{
    board::{
        TCA9535,
        expander::{OUTPUTS, SAFE},
    },
    bus::BoardI2c,
};

/// Its registers, each a pair: port 0, then port 1.
const INPUT: u8 = 0x00;
const OUTPUT: u8 = 0x02;
const CONFIG: u8 = 0x06;

pub type Error = <BoardI2c as embedded_hal_async::i2c::ErrorType>::Error;

/// The outputs' levels as last written.
static LATCH: Mutex<CriticalSectionRawMutex, u16> = Mutex::new(SAFE);

async fn write(i2c: &mut BoardI2c, reg: u8, value: u16) -> Result<(), Error> {
    let [port0, port1] = value.to_le_bytes();
    i2c.write(TCA9535, &[reg, port0, port1]).await
}

async fn read(i2c: &mut BoardI2c, reg: u8) -> Result<u16, Error> {
    let mut v = [0u8; 2];
    i2c.write_read(TCA9535, &[reg], &mut v).await?;
    Ok(u16::from_le_bytes(v))
}

/// Sets every output to its safe level, then makes them outputs: the latch
/// first, so that no pin goes through another level.
pub async fn init(i2c: &mut BoardI2c) -> Result<(), Error> {
    let mut latch = LATCH.lock().await;
    *latch = SAFE;
    write(i2c, OUTPUT, SAFE).await?;
    // a set bit is an input
    write(i2c, CONFIG, !OUTPUTS).await
}

/// Sets the outputs of `mask` to `levels`.
pub async fn set(i2c: &mut BoardI2c, mask: u16, levels: u16) -> Result<(), Error> {
    let mut latch = LATCH.lock().await;
    let next = (*latch & !mask) | (levels & mask);
    write(i2c, OUTPUT, next).await?;
    *latch = next;
    Ok(())
}

/// The outputs of `mask` are low and driven, as read back.
pub async fn confirm_low(i2c: &mut BoardI2c, mask: u16) -> Result<bool, Error> {
    let levels = read(i2c, OUTPUT).await?;
    let inputs = read(i2c, CONFIG).await?;
    Ok(levels & mask == 0 && inputs & mask == 0)
}

/// The levels on every pin.
pub async fn inputs(i2c: &mut BoardI2c) -> Result<u16, Error> {
    read(i2c, INPUT).await
}
