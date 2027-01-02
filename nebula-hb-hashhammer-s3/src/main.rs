//! Nebula hashboard firmware for the HashHammer (4x70 v2, 4x70 v3, 8x70 v3),
//! an ESP32-S3 (a BPI-Leaf-S3) in place of its 40-pin module: the board's
//! four or eight BM1370, run for a control board over USB with postcard-rpc
//! (see `nebula-hicd`). What the board does is in `nebula-hashhammer`; the
//! ESP32-S3's pins and its USB are here.
//!
//! | Signal       | J200 | ESP32-S3 |
//! |--------------|------|----------|
//! | chain TX, to the chips | 18 | GPIO37 |
//! | chain RX, from the chips | 16 | GPIO38 |
//! | v2: chips' reset, active low | 19 | GPIO8 |
//! | v2: VLS_OE, the level shifter's enable | 40 | GPIO21 |
//! | v3: chips' reset, active low | 12 | GPIO21 |
//! | v3: BI, the chain's busy input, low | 11 | GPIO15 |
//! | SEL, the board's bus from this module | 33 | GPIO13 |
//! | SR_CLK, the board-select token's clock | 29 | GPIO11 |
//! | SR_DAT, the token | 31 | GPIO12 |
//! | BUTTON, high when pressed (unused) | 13 | GPIO16 |
//! | I2C SDA | 27 | GPIO10 |
//! | I2C SCL | 28 | GPIO47 |

#![no_std]
#![no_main]

mod app;
mod module;
mod usb;

use defmt::info;
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_sync::mutex::Mutex;
use esp_backtrace as _;
use esp_hal::{
    clock::CpuClock,
    efuse,
    gpio::{Level, Output, OutputConfig, Pin},
    i2c::master::{Config as I2cConfig, I2c, SoftwareTimeout},
    rtc_cntl::Rtc,
    time::{Duration, Rate},
    timer::timg::TimerGroup,
    uart::{Config as UartConfig, RxConfig, Uart},
    usb::usb_serial_jtag::{Config as UsbConfig, UsbSerialJtag},
};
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
use postcard_rpc::server::{Dispatch, Server};
use static_cell::StaticCell;

use crate::{
    app::{AppServer, Context, Hashboard, RX_BUF, STORAGE, share_task},
    module::{AsicUart, Dog, Esp32S3, bus_line},
    usb::HostTx,
};

defmt::timestamp!("{=u64:us}", embassy_time::Instant::now().as_micros());

esp_bootloader_esp_idf::esp_app_desc!();

/// The longest I2C transfer takes a few milliseconds: past this, a device
/// holds the bus.
const I2C_TIMEOUT: Duration = Duration::from_millis(50);

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));

    // nothing driven high into the board: its supply may be off
    let low = |pin| Output::new(pin, Level::Low, OutputConfig::default());
    let link = Link::new(Lines {
        sel: low(p.GPIO13.degrade()),
        sr_clk: low(p.GPIO11.degrade()),
        sr_dat: low(p.GPIO12.degrade()),
        busy: low(p.GPIO15.degrade()),
        reset_v2: low(p.GPIO8.degrade()),
        oe_v2_reset_v3: low(p.GPIO21.degrade()),
    });

    esp_rtos::start(TimerGroup::new(p.TIMG0).timer0);
    info!(
        "{=str} {=str}",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION")
    );

    // the board's I2C bus, on its own pull-ups
    let i2c = I2c::new(
        p.I2C0,
        I2cConfig::default()
            .with_frequency(Rate::from_hz(board::I2C_HZ))
            .with_software_timeout(SoftwareTimeout::Transaction(I2C_TIMEOUT)),
    )
    .unwrap()
    .with_sda(bus_line(p.GPIO10))
    .with_scl(bus_line(p.GPIO47))
    .into_async();
    static BUS: StaticCell<BusMutex<Esp32S3>> = StaticCell::new();
    let bus = BUS.init(Mutex::new(i2c));

    // the chips' serial line, its reader woken at a quarter of the FIFO
    let uart_config = UartConfig::default()
        .with_baudrate(board::ASIC_BAUDRATE)
        .with_rx(RxConfig::default().with_fifo_full_threshold(32));
    // the board's U202 the other way round would be mended here, by
    // exchanging the two pins
    let uart = Uart::new(p.UART1, uart_config)
        .unwrap()
        .with_tx(p.GPIO37)
        .with_rx(p.GPIO38)
        .into_async();

    // the I/O expander's pins, each driven by one task
    static EXPANDER: StaticCell<Expander<Esp32S3>> = StaticCell::new();
    let pins = EXPANDER
        .init(Pca9555::new(bus::device::<Esp32S3>(bus), board::TCA9535))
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
    let parts = cooling::Parts {
        led: None,
        leds,
        fan_alert: pins.pin7,
        temp_alert: pins.pin12,
        dies: Dies::new(bus, Diodes::new(bus, selects)),
        watchdog: Dog(Rtc::new(p.RTC_TIMER).rwdt),
    };
    let hw = Hw {
        bus,
        link,
        uart: AsicUart::new(uart, uart_config),
        psu,
    };

    // USB and postcard-rpc
    let (rx, tx) = UsbSerialJtag::new(p.USB_DEVICE, p.GPIO20, p.GPIO19, UsbConfig::default())
        .unwrap()
        .into_async()
        .split();
    let (rx_impl, tx_impl) = STORAGE.init(rx, HostTx::new(tx)).unwrap();
    let mac = efuse::base_mac_address();
    let unique_id = mac
        .as_bytes()
        .iter()
        .fold(0, |id, &b| id << 8 | u64::from(b));
    let dispatcher = Hashboard::new(Context { unique_id }, spawner.into());
    let vkk = dispatcher.min_key_len();
    let mut server: AppServer = Server::new(tx_impl, rx_impl, RX_BUF.take(), dispatcher, vkk);

    spawner.spawn(cooling_task(bus, parts).unwrap());
    spawner.spawn(chain_task(hw).unwrap());
    spawner.spawn(share_task(server.sender()).unwrap());

    loop {
        // returns when the host does not read: wait for the next one
        let _ = server.run().await;
    }
}

#[embassy_executor::task]
async fn cooling_task(bus: &'static BusMutex<Esp32S3>, parts: cooling::Parts<Esp32S3>) {
    cooling::run(bus, parts).await
}

#[embassy_executor::task]
async fn chain_task(hw: Hw<Esp32S3>) {
    chain::run(hw).await
}
