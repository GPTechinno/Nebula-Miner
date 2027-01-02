//! Nebula hashboard firmware for the HashHammer (4x70 v2, 4x70 v3, 8x70 v3),
//! an RP2040 in place of its 40-pin module: the board's four or eight BM1370,
//! run for a control board over USB with postcard-rpc (see `nebula-hicd`). What the board does is in
//! `nebula-hashhammer`; the RP2040's pins and its USB are here.

#![no_std]
#![no_main]

mod app;
mod module;

use defmt::info;
use embassy_executor::Spawner;
use embassy_rp::{
    bind_interrupts,
    flash::{Blocking, Flash},
    gpio::{Level, Output},
    i2c,
    peripherals::{I2C1, UART1, USB},
    uart::{BufferedInterruptHandler, BufferedUart, Config as UartConfig},
    usb,
    watchdog::Watchdog,
};
use embassy_sync::mutex::Mutex;
use embassy_usb::UsbDevice;
use nebula_hashhammer::{
    board,
    bus::{self, BusMutex},
    chain::{self, Hw},
    cooling,
    dies::Dies,
    diodes::Diodes,
    expander::{self, Expander},
    link::{Lines, Link},
    power::Psu,
};
use pca9555::Pca9555;
use postcard_rpc::server::{Dispatch, Server, impls::embassy_usb_v0_6::USB_FS_MAX_PACKET_SIZE};
use static_cell::StaticCell;
use {defmt_rtt as _, panic_probe as _};

use crate::{
    app::{AppDriver, AppServer, Context, Hashboard, PBUFS, STORAGE, share_task},
    module::{AsicUart, Dog, Rp2040},
};

bind_interrupts!(struct Irqs {
    USBCTRL_IRQ => usb::InterruptHandler<USB>;
    UART1_IRQ => BufferedInterruptHandler<UART1>;
    I2C1_IRQ => i2c::InterruptHandler<I2C1>;
});

/// The module's flash (a Pico's W25Q16).
const FLASH_SIZE: usize = 2 * 1024 * 1024;

fn usb_config(serial: &'static str) -> embassy_usb::Config<'static> {
    let mut config = embassy_usb::Config::new(0x0000, 0x1337);
    config.manufacturer = Some("GPTechinno");
    config.product = Some("Nebula-HB-HashHammer");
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
    let mut p = embassy_rp::init(Default::default());

    // the flash's unique ID: the device's ID and serial number
    let mut flash = Flash::<_, Blocking, FLASH_SIZE>::new_blocking(p.FLASH.reborrow());
    let mut id = [0u8; 8];
    let unique_id = match flash.blocking_unique_id(&mut id) {
        Ok(()) => u64::from_be_bytes(id),
        Err(_) => 0,
    };
    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let serial = SERIAL.init(hex(unique_id));
    let serial = core::str::from_utf8(serial).unwrap();

    // nothing driven high into the board: its supply may be off
    let link = Link::new(Lines {
        sel: Output::new(p.PIN_12, Level::Low),
        sr_clk: Output::new(p.PIN_13, Level::Low),
        sr_dat: Output::new(p.PIN_14, Level::Low),
        busy: Output::new(p.PIN_16, Level::Low),
        reset_v2: Output::new(p.PIN_10, Level::Low),
        oe_v2_reset_v3: Output::new(p.PIN_11, Level::Low),
    });
    let led = Output::new(p.PIN_25, Level::Low);

    // the board's I2C bus, on its own pull-ups
    let mut i2c_config = i2c::Config::default();
    i2c_config.frequency = board::I2C_HZ;
    i2c_config.sda_pullup = false;
    i2c_config.scl_pullup = false;
    let i2c = i2c::I2c::new_async(p.I2C1, p.PIN_3, p.PIN_2, Irqs, i2c_config);
    static BUS: StaticCell<BusMutex<Rp2040>> = StaticCell::new();
    let bus = BUS.init(Mutex::new(i2c));

    // the chips' serial line
    static TX_BUF: StaticCell<[u8; 256]> = StaticCell::new();
    static RX_BUF: StaticCell<[u8; 1024]> = StaticCell::new();
    let mut uart_config = UartConfig::default();
    uart_config.baudrate = board::ASIC_BAUDRATE;
    let uart = BufferedUart::new(
        p.UART1,
        p.PIN_8,
        p.PIN_9,
        Irqs,
        TX_BUF.init([0; 256]),
        RX_BUF.init([0; 1024]),
        uart_config,
    );

    // the I/O expander's pins, each driven by one task
    static EXPANDER: StaticCell<Expander<Rp2040>> = StaticCell::new();
    let pins = EXPANDER
        .init(Pca9555::new(bus::device::<Rp2040>(bus), board::TCA9535))
        .split();
    let psu = Psu::new(
        bus,
        expander::Output::new(pins.pin13, false),
        expander::Output::new(pins.pin14, false),
        expander::Output::new(pins.pin15, false),
    );
    let leds = [pins.pin3, pins.pin4, pins.pin5, pins.pin6].map(|p| expander::Output::new(p, true));
    let selects =
        [pins.pin8, pins.pin9, pins.pin10, pins.pin11].map(|p| expander::Output::new(p, false));
    let dies = Dies::new(bus, Diodes::new(bus, selects));

    let parts = cooling::Parts {
        led: Some(led),
        leds,
        fan_alert: pins.pin7,
        temp_alert: pins.pin12,
        dies,
        watchdog: Dog::new(Watchdog::new(p.WATCHDOG)),
    };
    let hw = Hw {
        bus,
        link,
        uart: AsicUart(uart),
        psu,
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
    spawner.spawn(cooling_task(bus, parts).unwrap());
    spawner.spawn(chain_task(hw).unwrap());
    spawner.spawn(share_task(server.sender()).unwrap());

    loop {
        // returns when the host goes away: wait for the next one
        let _ = server.run().await;
    }
}

#[embassy_executor::task]
async fn usb_task(mut usb: UsbDevice<'static, AppDriver>) {
    usb.run().await;
}
#[embassy_executor::task]
async fn cooling_task(bus: &'static BusMutex<Rp2040>, parts: cooling::Parts<Rp2040>) {
    cooling::run(bus, parts).await
}

#[embassy_executor::task]
async fn chain_task(hw: Hw<Rp2040>) {
    chain::run(hw).await
}
