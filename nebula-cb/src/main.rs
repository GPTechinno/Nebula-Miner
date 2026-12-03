//! Nebula control board firmware, on a NUCLEO-H743ZI2: hashboards running
//! the Nebula hashboard firmware on its USB OTG FS port (CN13), directly or
//! behind a hub, mining for a Stratum V1 pool over its Ethernet port.
//!
//! The pool comes from the environment at build time: `POOL_HOST`,
//! `POOL_PORT`, `POOL_USER` (the payout address and worker), `POOL_PASS`;
//! and the ST-LINK's clock, `HSE_HZ` (8 MHz by default).

#![no_std]
#![no_main]

mod board;
mod config;
mod pool;
mod usb;
mod work;

use core::sync::atomic::Ordering;

use defmt::{info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_net::{StackStorage, StaticPool};
use embassy_stm32::{
    bind_interrupts,
    eth::{self, Ethernet, GenericPhy, PacketQueue, Sma},
    gpio::{Level, Output, Speed},
    peripherals::{self, ETH, ETH_SMA},
    rng::{self, Rng},
    time::Hertz,
    usb::{HostDriver, HostInterruptHandler},
};
use embassy_time::{Duration, Timer};
use static_cell::{ConstStaticCell, StaticCell};
use {defmt_rtt as _, panic_probe as _};

use crate::work::{BOARDS_HASHING, POOL_UP};

bind_interrupts!(struct Irqs {
    ETH => eth::InterruptHandler<ETH>;
    RNG => rng::InterruptHandler<peripherals::RNG>;
    OTG_FS => HostInterruptHandler<peripherals::USB_OTG_FS>;
});

type Device = Ethernet<'static, ETH, GenericPhy<Sma<'static, ETH_SMA>>>;

/// The level of PD10 that turns CN13's VBUS switch on.
const VBUS_ON: Level = Level::Low;

/// 400 MHz from the ST-LINK's clock (HSE bypass, [`config::HSE_HZ`]); the
/// USB's 48 MHz from PLL3, crystal accurate as a host's frame timing needs;
/// the RNG on the HSI48.
fn rcc() -> embassy_stm32::Config {
    use embassy_stm32::rcc::*;
    // PLL1's VCO at 800 MHz; PLL3's at 192 MHz from 4 MHz, or at 240 MHz
    // from 1.25 MHz
    let (pll1_prediv, pll1_mul, pll3_prediv, pll3_mul, pll3_divq) = match config::HSE_HZ {
        6_250_000 => (
            PllPreDiv::Div1,
            PllMul::Mul128,
            PllPreDiv::Div5,
            PllMul::Mul192,
            PllDiv::Div5,
        ),
        _ => (
            PllPreDiv::Div4,
            PllMul::Mul400,
            PllPreDiv::Div2,
            PllMul::Mul48,
            PllDiv::Div4,
        ),
    };
    let mut config = embassy_stm32::Config::default();
    config.rcc.hse = Some(Hse {
        freq: Hertz(config::HSE_HZ),
        mode: HseMode::Bypass,
    });
    config.rcc.hsi48 = Some(Default::default());
    config.rcc.pll1 = Some(Pll {
        source: PllSource::Hse,
        prediv: pll1_prediv,
        mul: pll1_mul,
        fracn: None,
        divp: Some(PllDiv::Div2),
        divq: None,
        divr: None,
    });
    config.rcc.pll3 = Some(Pll {
        source: PllSource::Hse,
        prediv: pll3_prediv,
        mul: pll3_mul,
        fracn: None,
        divp: None,
        divq: Some(pll3_divq),
        divr: None,
    });
    config.rcc.sys = Sysclk::Pll1P;
    config.rcc.ahb_pre = AHBPrescaler::Div2;
    config.rcc.apb1_pre = APBPrescaler::Div2;
    config.rcc.apb2_pre = APBPrescaler::Div2;
    config.rcc.apb3_pre = APBPrescaler::Div2;
    config.rcc.apb4_pre = APBPrescaler::Div2;
    config.rcc.voltage_scale = VoltageScale::Scale1;
    config.rcc.mux.usbsel = mux::Usbsel::Pll3Q;
    config
}

#[embassy_executor::task]
async fn net_task(mut runner: embassy_net::Runner<'static>) -> ! {
    runner.run().await
}

/// Green: mining; yellow: the pool but no hashboard; red: no pool.
#[embassy_executor::task]
async fn led_task(
    mut green: Output<'static>,
    mut yellow: Output<'static>,
    mut red: Output<'static>,
) -> ! {
    loop {
        let pool = POOL_UP.load(Ordering::Relaxed);
        let boards = BOARDS_HASHING.load(Ordering::Relaxed);
        green.set_level((pool && boards > 0).into());
        yellow.set_level((pool && boards == 0).into());
        red.set_level((!pool).into());
        Timer::after(Duration::from_millis(500)).await;
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) -> ! {
    let p = embassy_stm32::init(rcc());
    info!("nebula-cb {}", env!("CARGO_PKG_VERSION"));

    spawner.spawn(unwrap!(led_task(
        Output::new(p.PB0, Level::Low, Speed::Low),
        Output::new(p.PE1, Level::Low, Speed::Low),
        Output::new(p.PB14, Level::High, Speed::Low),
    )));

    // USB host on CN13, its VBUS on
    let _vbus = Output::new(p.PD10, VBUS_ON, Speed::Low);
    let driver = HostDriver::new_fs_host(p.USB_OTG_FS, p.PA12, p.PA11, Irqs);
    spawner.spawn(unwrap!(usb::usb_task(spawner, driver)));

    // Ethernet (RMII to the LAN8742A), DHCP
    let mut rng = Rng::new(p.RNG, Irqs);
    let mut seed = [0; 8];
    rng.blocking_fill_bytes(&mut seed);
    // a locally administered address from the chip's unique ID
    let uid = embassy_stm32::uid::uid();
    let mac = [0x02, uid[0], uid[2], uid[4], uid[6], uid[8]];
    static PACKETS: StaticCell<PacketQueue<4, 4>> = StaticCell::new();
    let device = unwrap!(Ethernet::new(
        PACKETS.init(PacketQueue::new()),
        p.ETH,
        p.PA1,
        p.PA7,
        p.PC4,
        p.PC5,
        p.PG13,
        p.PB13,
        p.PG11,
        mac,
        p.ETH_SMA,
        p.PA2,
        p.PC1,
        Irqs,
    ));
    static STACK: StaticCell<StackStorage> = StaticCell::new();
    static POOL: ConstStaticCell<StaticPool<1520, 16, 8>> = ConstStaticCell::new(StaticPool::new());
    let (stack, runner) = embassy_net::Stack::new(
        STACK.init(StackStorage::new()),
        POOL.take(),
        u64::from_le_bytes(seed),
    );
    static DEVICE: StaticCell<Device> = StaticCell::new();
    let iface = unwrap!(stack.add_iface_borrowed(DEVICE.init(device)));
    unwrap!(iface.set_dhcpv4(Some(Default::default())));
    spawner.spawn(unwrap!(net_task(runner)));
    if embassy_time::with_timeout(Duration::from_secs(10), iface.wait_config_up())
        .await
        .is_err()
    {
        warn!("no DHCP lease yet");
        iface.wait_config_up().await;
    }
    info!("network up");
    spawner.spawn(unwrap!(pool::pool_task(stack)));

    loop {
        Timer::after(Duration::from_secs(3600)).await;
    }
}
