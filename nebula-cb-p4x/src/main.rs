//! Nebula control board firmware, on an M5Stack CoreP4X (ESP32-P4):
//! hashboards running the Nebula hashboard firmware on its USB-C host port
//! (the full-speed OTG), directly or behind a hub, mining for a Stratum V1
//! pool over its Ethernet port. The logs go over RTT, read through the
//! ESP32-P4's USB JTAG on the programming USB-C port (UART0 with the feature
//! `log-uart`); its screen shows a dashboard of the miner.
//!
//! The miner's tasks run on the main thread; the screen's on a thread of
//! lower priority, which gets the CPU only when they leave it.
//!
//! The pool comes from the environment at build time: `POOL_HOST`,
//! `POOL_PORT`, `POOL_USER` (the payout address and worker), `POOL_PASS`.

#![no_std]
#![no_main]

extern crate alloc;

mod board;
mod config;
mod display;
mod ioe;
mod pool;
mod status;
mod usb;
mod work;

use defmt::{info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_net::{Runner, Stack, StackResources};
use embassy_time::{Duration, Timer};
use esp_hal::{
    Async,
    clock::CpuClock,
    ethernet::{
        Ethernet, EthernetDmaStorage, RmiiPinBundle, clock::ExternalRefClock,
        phy::generic::GenericPhy,
    },
    gpio::{Level, Output, OutputConfig},
    i2c::master::{Config as I2cConfig, I2c},
    rng::Rng,
    time::Rate,
    timer::timg::TimerGroup,
    usb::otg::{Usb, embassy_usb_host},
};
use static_cell::StaticCell;
use esp_backtrace as _;
#[cfg(feature = "log-rtt")]
use defmt_rtt as _;
#[cfg(feature = "log-uart")]
use esp_println as _;

#[cfg(not(any(feature = "log-rtt", feature = "log-uart")))]
compile_error!("one of the features `log-rtt` and `log-uart` must be enabled");
#[cfg(all(feature = "log-rtt", feature = "log-uart"))]
compile_error!("the features `log-rtt` and `log-uart` exclude each other");

defmt::timestamp!("{=u64:ms}", embassy_time::Instant::now().as_millis());

esp_bootloader_esp_idf::esp_app_desc!();

type Device = Ethernet<'static, Async, GenericPhy>;

/// The IP101GRI's address on the MDIO bus.
const PHY_ADDRESS: u8 = 1;
/// The main thread's priority: above the screen's.
const MAIN_PRIORITY: usize = display::PRIORITY + 1;
/// The heap in internal RAM, bytes: the screen's small allocations, before PSRAM.
const HEAP_SIZE: usize = 48 * 1024;

#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Device>) -> ! {
    runner.run().await
}

/// Keeps the status's network part up to date.
#[embassy_executor::task]
async fn net_status_task(stack: Stack<'static>) -> ! {
    loop {
        let config = stack.config_v4();
        status::set_network(
            stack.is_link_up(),
            config
                .as_ref()
                .map(|c| (c.address.address().octets(), c.address.prefix_len())),
            config.and_then(|c| c.gateway).map(|g| g.octets()),
        );
        Timer::after(Duration::from_millis(500)).await;
    }
}

/// Puts the full-speed OTG on the first full-speed PHY, the USB-C host port's
/// GPIO24 and GPIO25 (the USB Serial/JTAG then on the second, the programming
/// port's GPIO26 and GPIO27, as the board's eFuse has them), their pads at
/// their strongest drive.
fn otg_on_usb_c() {
    // SAFETY: registers no driver of this firmware touches
    let lp_sys = unsafe { &*esp32p4::LP_SYS::ptr() };
    lp_sys.usb_ctrl().modify(|_, w| {
        w.sw_hw_usb_phy_sel().set_bit();
        w.sw_usb_phy_sel().set_bit();
        w
    });
    // SAFETY: as above, for the two pads of the USB-C port
    let io_mux = unsafe { &*esp32p4::IO_MUX::ptr() };
    for pad in [24, 25] {
        io_mux
            .gpio(pad)
            .modify(|_, w| unsafe { w.fun_drv().bits(3) });
    }
}

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0);
    esp_rtos::CurrentThreadHandle::get().set_priority(MAIN_PRIORITY);
    esp_alloc::heap_allocator!(size: HEAP_SIZE);
    info!("nebula-cb-p4x {}", env!("CARGO_PKG_VERSION"));

    // the internal I2C bus: the M5IOE1 switches the PHY's 3.3 V and the
    // USB-C host port's 5 V, then the screen's supply, reset and backlight
    let i2c = I2c::new(
        p.I2C1,
        I2cConfig::default().with_frequency(Rate::from_khz(100)),
    )
    .unwrap()
    .with_sda(p.GPIO11)
    .with_scl(p.GPIO9)
    .into_async();
    let mut ioe = ioe::Ioe::new(i2c);
    for (pin, what) in [
        (ioe::RAIL_3V3, "the 3.3 V rail"),
        (ioe::USB_C_HOST_5V, "the USB-C port's 5 V"),
    ] {
        if let Err(e) = ioe.output(pin, true).await {
            warn!("M5IOE1: {} not switched on: {}", what, e);
        }
    }

    // the screen, on its own thread
    display::start(display::Parts {
        psram: p.PSRAM,
        dsi: p.MIPI_DSI,
        vdma: p.VDMA_CH0,
        i2c: ioe.release(),
    });

    // USB host on the USB-C port
    otg_on_usb_c();
    let driver = embassy_usb_host::Driver::new(Usb::new_fs(p.USB_FS, p.GPIO27, p.GPIO26));
    spawner.spawn(unwrap!(usb::usb_task(spawner, driver)));

    // Ethernet: the IP101GRI over RMII, its 50 MHz reference clock in on
    // GPIO32, out of reset once its rail is up; DHCP
    let mut phy_reset = Output::new(p.GPIO52, Level::Low, OutputConfig::default());
    Timer::after(Duration::from_millis(10)).await;
    phy_reset.set_high();
    Timer::after(Duration::from_millis(10)).await;
    // the Ethernet's address is the chip's base address plus 3
    let mut mac = [0; 6];
    mac.copy_from_slice(esp_hal::efuse::base_mac_address().as_bytes());
    mac[5] = mac[5].wrapping_add(3);
    status::set_mac(mac);
    static STORAGE: StaticCell<EthernetDmaStorage<8, 8>> = StaticCell::new();
    let device = Ethernet::new(
        p.ETH,
        STORAGE.init(EthernetDmaStorage::new()),
        mac,
        GenericPhy::new(PHY_ADDRESS),
        RmiiPinBundle {
            clock: ExternalRefClock::new(p.GPIO32),
            rxd0: p.GPIO29,
            rxd1: p.GPIO30,
            rx_dv: p.GPIO28,
            txd0: p.GPIO41,
            txd1: p.GPIO35,
            tx_en: p.GPIO33,
            mdc: p.GPIO31,
            mdio: p.GPIO36,
        },
    )
    .unwrap()
    .into_async();
    let rng = Rng::new();
    let seed = u64::from(rng.random()) << 32 | u64::from(rng.random());
    static RESOURCES: StaticCell<StackResources<4>> = StaticCell::new();
    let (stack, runner) = embassy_net::new(
        device,
        embassy_net::Config::dhcpv4(Default::default()),
        RESOURCES.init(StackResources::new()),
        seed,
    );
    spawner.spawn(unwrap!(net_task(runner)));
    spawner.spawn(unwrap!(net_status_task(stack)));
    if embassy_time::with_timeout(Duration::from_secs(10), stack.wait_config_up())
        .await
        .is_err()
    {
        warn!("no DHCP lease yet");
        stack.wait_config_up().await;
    }
    info!("network up");
    spawner.spawn(unwrap!(pool::pool_task(stack)));

    let _phy_reset = phy_reset;
    loop {
        Timer::after(Duration::from_secs(3600)).await;
    }
}
