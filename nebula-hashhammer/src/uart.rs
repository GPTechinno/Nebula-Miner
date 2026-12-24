//! The chips' serial line as `bm13xx-chain` borrows it, its baud rate
//! included. An error on reception (noise, a buffer that overflowed) costs
//! the frame it falls in, which the chain drops, not the chain.

use bm13xx_chain::Baud;
use embedded_io_async::{ErrorType, Read, ReadReady, Write};

pub struct Line<'a, U> {
    uart: &'a mut U,
    errors: u32,
}

impl<'a, U> Line<'a, U> {
    pub fn new(uart: &'a mut U) -> Self {
        Self { uart, errors: 0 }
    }
}

impl<U: Baud> Baud for Line<'_, U> {
    fn set_baudrate(&mut self, baudrate: u32) {
        self.uart.set_baudrate(baudrate);
    }
}

impl<U: ErrorType> ErrorType for Line<'_, U> {
    type Error = U::Error;
}

impl<U: Read> Read for Line<'_, U> {
    /// 0 bytes after an error, not at an end.
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, U::Error> {
        match self.uart.read(buf).await {
            Ok(n) => Ok(n),
            Err(e) => {
                self.errors = self.errors.saturating_add(1);
                // the first ones, then ever fewer
                if self.errors.is_power_of_two() {
                    defmt::warn!(
                        "the chips' line, error {=u32}: {}",
                        self.errors,
                        defmt::Debug2Format(&e)
                    );
                }
                Ok(0)
            }
        }
    }
}

impl<U: ReadReady> ReadReady for Line<'_, U> {
    fn read_ready(&mut self) -> Result<bool, U::Error> {
        self.uart.read_ready()
    }
}

impl<U: Write> Write for Line<'_, U> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, U::Error> {
        self.uart.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), U::Error> {
        self.uart.flush().await
    }
}
