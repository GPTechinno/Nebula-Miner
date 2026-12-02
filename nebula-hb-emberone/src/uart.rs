//! The chips' serial line, with the baud rate bm13xx-chain changes.

use bm13xx_chain::Baud;
use embassy_rp::uart::{BufferedUart, Error};
use embedded_io_async::{ErrorType, Read, ReadReady, Write};

pub struct AsicUart(pub BufferedUart);

impl Baud for AsicUart {
    fn set_baudrate(&mut self, baudrate: u32) {
        self.0.set_baudrate(baudrate);
    }
}

impl Baud for &mut AsicUart {
    fn set_baudrate(&mut self, baudrate: u32) {
        self.0.set_baudrate(baudrate);
    }
}

impl ErrorType for AsicUart {
    type Error = Error;
}

impl Read for AsicUart {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        self.0.read(buf).await
    }
}

impl ReadReady for AsicUart {
    fn read_ready(&mut self) -> Result<bool, Error> {
        self.0.read_ready()
    }
}

impl Write for AsicUart {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Error> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Error> {
        self.0.flush().await
    }
}
