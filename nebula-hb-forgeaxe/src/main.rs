//! Nebula hashboard firmware for the Braiins Forge Axe's RP2350B: the
//! board's four BM1370, run for a control board over USB with postcard-rpc
//! (see `nebula-hicd`). The board's own fans, supervisor and lights are
//! driven here too.

#![no_std]
#![no_main]

mod app;
mod board;
mod bus;
mod chain;
mod cooling;
mod diag;
mod eeprom;
mod flash;
mod power;
mod status;
mod supervisor;
mod uart;

use defmt::info;
use embassy_executor::Spawner;
use embassy_rp::{
    bind_interrupts, dma,
    gpio::{Input, Level, Output, Pull},
    i2c, otp,
    peripherals::{DMA_CH0, I2C1, PIO1, UART1, USB},
    pio::{self, Pio},
    pio_programs::ws2812::{PioWs2812, PioWs2812Program},
    uart::{BufferedInterruptHandler, BufferedUart, Config as UartConfig},
    usb,
    watchdog::Watchdog,
};
use embassy_usb::UsbDevice;
use postcard_rpc::server::{Dispatch, Server, impls::embassy_usb_v0_6::USB_FS_MAX_PACKET_SIZE};
use static_cell::StaticCell;
use {defmt_rtt as _, panic_probe as _};

use crate::{
    app::{AppDriver, AppServer, Context, Hashboard, PBUFS, STORAGE},
    chain::{Hw, Led, Lights},
    flash::Store,
    power::Psu,
    uart::AsicUart,
};

bind_interrupts!(struct Irqs {
    USBCTRL_IRQ => usb::InterruptHandler<USB>;
    UART1_IRQ => BufferedInterruptHandler<UART1>;
    I2C1_IRQ => i2c::InterruptHandler<I2C1>;
    PIO1_IRQ_0 => pio::InterruptHandler<PIO1>;
    DMA_IRQ_0 => dma::InterruptHandler<DMA_CH0>;
});

fn usb_config(serial: &'static str) -> embassy_usb::Config<'static> {
    let mut config = embassy_usb::Config::new(0x0000, 0x1337);
    config.manufacturer = Some("GPTechinno");
    config.product = Some("Nebula-HB-ForgeAxe");
    config.serial_number = Some(serial);
    config.device_class = 0xEF;
    config.device_sub_class = 0x02;
    config.device_protocol = 0x01;
    config.composite_with_iads = true;
    config
}

/// `id` in 16 upper-case hex digits.
fn hex(id: u64) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (i, c) in out.iter_mut().enumerate() {
        let nibble = (id >> (60 - 4 * i)) as u8 & 0xF;
        *c = if nibble < 10 {
            b'0' + nibble
        } else {
            b'A' + nibble - 10
        };
    }
    out
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    info!(
        "{=str} {=str}",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION")
    );
    let p = embassy_rp::init(Default::default());

    let watchdog = Watchdog::new(p.WATCHDOG);
    if let Some(reason) = watchdog.reset_reason() {
        defmt::warn!("reset by the watchdog: {}", defmt::Debug2Format(&reason));
    }

    // the chip's unique ID: the device's ID and serial number
    let unique_id = otp::get_chipid().unwrap_or(0);
    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let serial = SERIAL.init(hex(unique_id));
    let serial = core::str::from_utf8(serial).unwrap();

    // the chips held in reset, their supply off, the lights off
    let resetn = Output::new(p.PIN_32, Level::Low);
    let pwr_en = Output::new(p.PIN_33, Level::Low);
    let vr_rdy = Input::new(p.PIN_30, Pull::Up);
    let led_alive = Output::new(p.PIN_6, Level::High);
    let led_error = Led(Output::new(p.PIN_7, Level::High));
    let led_hashing = Led(Output::new(p.PIN_8, Level::High));
    let _led_spare = Output::new(p.PIN_9, Level::High);

    // the I2C bus, shared
    let mut i2c_config = i2c::Config::default();
    i2c_config.frequency = board::I2C_HZ;
    let i2c = i2c::I2c::new_async(p.I2C1, p.PIN_3, p.PIN_2, Irqs, i2c_config);
    let bus = bus::share(i2c);

    // the chips' serial line
    static TX_BUF: StaticCell<[u8; 256]> = StaticCell::new();
    static RX_BUF: StaticCell<[u8; 1024]> = StaticCell::new();
    let mut uart_config = UartConfig::default();
    uart_config.baudrate = board::ASIC_BAUDRATE;
    let uart = BufferedUart::new(
        p.UART1,
        p.PIN_4,
        p.PIN_5,
        Irqs,
        TX_BUF.init([0; 256]),
        RX_BUF.init([0; 1024]),
        uart_config,
    );

    // the LED ring
    let Pio {
        mut common, sm0, ..
    } = Pio::new(p.PIO1, Irqs);
    let program = PioWs2812Program::new(&mut common);
    let ring = PioWs2812::new(&mut common, sm0, p.DMA_CH0, Irqs, p.PIN_45, &program);

    bus::log_scan(bus).await;
    let psu = Psu::new(bus, pwr_en, vr_rdy).await;
    let mut flash = Store::new(p.FLASH);
    diag::load(&mut flash);
    let hw = Hw {
        uart: AsicUart(uart),
        resetn,
        psu,
        flash,
        seed: unique_id,
        lights: Lights {
            ring,
            led_hashing,
            led_error,
        },
    };

    // USB and postcard-rpc
    let driver = usb::Driver::new(p.USB, Irqs);
    let pbufs = PBUFS.take();
    let (device, tx_impl, rx_impl) = STORAGE.init_poststation(
        driver,
        usb_config(serial),
        pbufs.tx_buf.as_mut_slice(),
        USB_FS_MAX_PACKET_SIZE,
    );
    let dispatcher = Hashboard::new(Context { unique_id }, spawner.into());
    let vkk = dispatcher.min_key_len();
    let mut server: AppServer = Server::new(
        tx_impl,
        rx_impl,
        pbufs.rx_buf.as_mut_slice(),
        dispatcher,
        vkk,
    );
    spawner.spawn(usb_task(device).unwrap());
    spawner.spawn(supervisor::supervisor_task(bus::device(bus)).unwrap());
    spawner.spawn(cooling::cooling_task(bus, led_alive, watchdog).unwrap());
    spawner.spawn(chain::chain_task(hw, server.sender()).unwrap());

    loop {
        // returns when the host goes away: wait for the next one
        let _ = server.run().await;
    }
}

#[embassy_executor::task]
async fn usb_task(mut usb: UsbDevice<'static, AppDriver>) {
    usb.run().await;
}
