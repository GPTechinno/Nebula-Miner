//! The control board's link: the ESP32-S3's USB Serial/JTAG controller, a
//! serial port to the host, on which the frames of postcard-rpc go in COBS,
//! each ended by a 0. The same USB port carries the JTAG that flashes the
//! firmware and reads its log.

use embassy_time::{Duration, with_timeout};
use embedded_io_async::{ErrorKind, ErrorType, Write};
use esp_hal::{Async, usb::usb_serial_jtag::UsbSerialJtagTx};

/// How long the host has to take a packet: the firmware does not wait for one
/// that does not read.
const HOST_TIMEOUT: Duration = Duration::from_millis(100);

/// The frames to the host, each sent at once.
pub struct HostTx {
    tx: UsbSerialJtagTx<'static, Async>,
    /// The host did not take the end of a frame: the next one starts by
    /// ending it.
    torn: bool,
}

impl HostTx {
    pub fn new(tx: UsbSerialJtagTx<'static, Async>) -> Self {
        // what the boot left on the line is no frame
        Self { tx, torn: true }
    }

    /// Writes some of `buf`, or gives up on a host that does not read.
    async fn put(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        match with_timeout(HOST_TIMEOUT, self.tx.write_async(buf)).await {
            Ok(Ok(n)) => Ok(n),
            _ => {
                self.torn = true;
                Err(ErrorKind::TimedOut)
            }
        }
    }
}

impl ErrorType for HostTx {
    type Error = ErrorKind;
}

impl Write for HostTx {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        if self.torn {
            self.put(&[0]).await?;
            self.torn = false;
        }
        let n = self.put(buf).await?;
        // a frame's end
        if n == buf.len() && buf.last() == Some(&0) {
            self.flush().await?;
        }
        Ok(n)
    }

    async fn flush(&mut self) -> Result<(), ErrorKind> {
        // the frame is in the FIFO: a host that comes back later takes it
        let _ = with_timeout(HOST_TIMEOUT, self.tx.flush_async()).await;
        Ok(())
    }
}
