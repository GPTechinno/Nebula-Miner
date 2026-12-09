//! The supervisor's heartbeat: the SLG46826 holds the board in reset unless
//! its virtual input rises every few seconds. The heartbeat starts once the
//! regulator is set up, and keeps a running board alive: it never brings
//! one up.

use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Ticker, Timer, with_timeout};
use embedded_hal_async::i2c::I2c;

use crate::{
    board::{HEARTBEAT_HIGH, HEARTBEAT_PERIOD, HEARTBEAT_REG, SLG46826},
    bus::BoardI2c,
};

/// Starts the heartbeat.
static START: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Asks for a pulse now.
static NOW: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// A pulse ended.
static PULSED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn start() {
    START.signal(());
}

/// A pulse now, the next ones a period after it; false when it did not end
/// within a second (the heartbeat not started, or the bus failing).
pub async fn pulse_now() -> bool {
    PULSED.reset();
    NOW.signal(());
    with_timeout(Duration::from_secs(1), PULSED.wait())
        .await
        .is_ok()
}

/// Drives the input low, high for a while, then low again: the first write
/// makes the second a rising edge whatever the input was left at.
async fn pulse(
    i2c: &mut BoardI2c,
) -> Result<(), <BoardI2c as embedded_hal_async::i2c::ErrorType>::Error> {
    i2c.write(SLG46826, &[HEARTBEAT_REG, 0x00]).await?;
    i2c.write(SLG46826, &[HEARTBEAT_REG, 0x01]).await?;
    Timer::after(HEARTBEAT_HIGH).await;
    i2c.write(SLG46826, &[HEARTBEAT_REG, 0x00]).await
}

#[embassy_executor::task]
pub async fn supervisor_task(mut i2c: BoardI2c) {
    START.wait().await;
    defmt::info!("supervisor: heartbeat started");
    let mut ticker = Ticker::every(HEARTBEAT_PERIOD);
    let mut failing = false;
    loop {
        match pulse(&mut i2c).await {
            Ok(()) => {
                if failing {
                    defmt::info!("supervisor: heartbeat back");
                    failing = false;
                }
                PULSED.signal(());
            }
            Err(e) => {
                if !failing {
                    defmt::error!("supervisor: heartbeat failed: {}", e);
                    failing = true;
                }
            }
        }
        if let Either::Second(()) = select(ticker.next(), NOW.wait()).await {
            ticker.reset();
        }
    }
}
