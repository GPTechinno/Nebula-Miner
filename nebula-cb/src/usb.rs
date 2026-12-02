//! The USB host: the device on the root port, a hub's devices, and a
//! [`board_task`] for each hashboard among them.

use core::{cell::RefCell, num::NonZeroU8};

use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_stm32::{peripherals::USB_OTG_FS, usb::HostDriver};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::Timer;
use embassy_usb::{
    class::hub::host::{HubEvent, HubHandler},
    host::{
        BusController, BusHandle, BusRoute, BusState,
        descriptor::ConfigurationDescriptorChain,
        handler::{EnumerationInfo, HandlerEvent},
    },
};
use embassy_usb_driver::{
    Direction, EndpointAddress, EndpointInfo, EndpointInterval, EndpointType,
    host::{DeviceEvent, UsbHostAllocator, UsbHostController, pipe},
};

use crate::{
    board::{GONE, board_task},
    config::MAX_BOARDS,
};

pub type Driver = HostDriver<'static, USB_OTG_FS>;
pub type Alloc = <Driver as UsbHostController<'static>>::Allocator;
type Bus = BusHandle<'static, Alloc>;

/// The interface of a postcard-rpc device.
const VENDOR_CLASS: (u8, u8, u8) = (0xFF, 0xCA, 0x7D);
/// Ports of a hub followed.
const HUB_PORTS: usize = 8;

/// The address of the board each slot drives.
static SLOTS: Mutex<CriticalSectionRawMutex, RefCell<[Option<u8>; MAX_BOARDS]>> =
    Mutex::new(RefCell::new([None; MAX_BOARDS]));

/// A board's task ended.
pub fn release(slot: usize) {
    SLOTS.lock(|s| s.borrow_mut()[slot] = None);
}

/// The device at `address` went away.
fn detach(bus: &Bus, address: u8) {
    let slot = SLOTS.lock(|s| s.borrow().iter().position(|a| *a == Some(address)));
    if let Some(slot) = slot {
        GONE[slot].signal(());
    }
    bus.free_address(address);
}

#[embassy_executor::task]
pub async fn usb_task(spawner: Spawner, driver: Driver) -> ! {
    static BUS_STATE: BusState = BusState::new();
    let (mut ctrl, bus) = embassy_usb::host::bus(driver, &BUS_STATE);
    let mut config = [0u8; 512];
    loop {
        let speed = ctrl.wait_for_connection().await;
        info!("USB: a device on the root port, {}", speed);
        let (dev, len) = match bus.enumerate(BusRoute::Direct(speed), &mut config).await {
            Ok(r) => r,
            Err(e) => {
                warn!("USB: enumeration failed: {}", e);
                wait_disconnect(&mut ctrl).await;
                continue;
            }
        };
        let address = dev.device_address;
        if dev.device_desc.device_class == 0x09 {
            hub(&mut ctrl, &bus, &dev, &mut config, spawner).await;
        } else {
            attach(&bus, &dev, &config[..len], spawner);
            wait_disconnect(&mut ctrl).await;
        }
        info!("USB: the root port's device went away");
        let used = SLOTS.lock(|s| *s.borrow());
        for a in used.into_iter().flatten() {
            detach(&bus, a);
        }
        bus.free_address(address);
    }
}

async fn wait_disconnect(ctrl: &mut BusController<'static, Driver>) {
    while !matches!(
        ctrl.wait_for_device_event().await,
        DeviceEvent::Disconnected
    ) {}
}

/// Follows a hub's ports until it goes away.
async fn hub(
    ctrl: &mut BusController<'static, Driver>,
    bus: &Bus,
    dev: &EnumerationInfo,
    config: &mut [u8],
    spawner: Spawner,
) {
    let mut hub = match HubHandler::<'static, Alloc, HUB_PORTS>::try_register(bus, dev).await {
        Ok(h) => h,
        Err(e) => {
            warn!("USB: hub not taken: {}", e);
            wait_disconnect(ctrl).await;
            return;
        }
    };
    info!("USB: hub at {}", dev.device_address);
    loop {
        match select(ctrl.wait_for_device_event(), hub.wait_for_event()).await {
            Either::First(DeviceEvent::Disconnected) => return,
            Either::First(_) => {}
            Either::Second(Ok(HandlerEvent::HandlerEvent(HubEvent::DeviceDetected {
                port,
                speed,
            }))) => {
                info!("USB: a device on hub port {}, {}", port, speed);
                match hub.enumerate_port(config, port, speed).await {
                    Ok((child, len)) => attach(bus, &child, &config[..len], spawner),
                    Err(e) => warn!("USB: enumeration on port {} failed: {}", port, e),
                }
            }
            Either::Second(Ok(HandlerEvent::HandlerEvent(HubEvent::DeviceRemoved {
                address,
                port,
            }))) => {
                info!("USB: hub port {} emptied", port);
                if let Some(a) = address.map(NonZeroU8::get) {
                    detach(bus, a);
                }
            }
            Either::Second(Ok(HandlerEvent::HandlerDisconnected)) => return,
            Either::Second(Ok(HandlerEvent::NoChange)) => {}
            Either::Second(Err(e)) => {
                warn!("USB: hub: {}", e);
                Timer::after_millis(100).await;
            }
        }
    }
}

/// The bulk endpoints of the postcard-rpc interface: IN and its packet size,
/// OUT and its packet size.
fn find_vendor(config: &[u8]) -> Option<((u8, u16), (u8, u16))> {
    let cfg = ConfigurationDescriptorChain::try_from_slice(config).ok()?;
    for iface in cfg.iter_interface() {
        if (
            iface.interface_class,
            iface.interface_subclass,
            iface.interface_protocol,
        ) != VENDOR_CLASS
        {
            continue;
        }
        let (mut ep_in, mut ep_out) = (None, None);
        for ep in iface.iter_endpoints() {
            if ep.transfer_type() != 0x02 {
                continue;
            }
            let e = (ep.endpoint_address, ep.packet_size());
            if ep.is_in() {
                ep_in = Some(e);
            } else {
                ep_out = Some(e);
            }
        }
        return Some((ep_in?, ep_out?));
    }
    None
}

fn endpoint(address: u8, mps: u16, direction: Direction) -> EndpointInfo {
    EndpointInfo::new(
        EndpointAddress::from_parts(usize::from(address & 0x0F), direction),
        EndpointType::Bulk,
        mps,
        EndpointInterval::NONE,
    )
}

/// Starts a board task for a hashboard: its two bulk pipes, no control pipe
/// (the board needs none once configured).
fn attach(bus: &Bus, dev: &EnumerationInfo, config: &[u8], spawner: Spawner) {
    let d = &dev.device_desc;
    let Some(((in_ep, in_mps), (out_ep, out_mps))) = find_vendor(config) else {
        info!(
            "USB: {:04x}:{:04x} at {} is not a hashboard",
            d.vendor_id, d.product_id, dev.device_address
        );
        return;
    };
    let Some(slot) = SLOTS.lock(|s| s.borrow().iter().position(Option::is_none)) else {
        warn!("USB: {} hashboards already, this one is left", MAX_BOARDS);
        return;
    };
    let split = dev.split();
    let address = dev.device_address;
    let rx = bus.alloc_pipe::<pipe::Bulk, pipe::In>(
        address,
        &endpoint(in_ep, in_mps, Direction::In),
        split,
    );
    let tx = bus.alloc_pipe::<pipe::Bulk, pipe::Out>(
        address,
        &endpoint(out_ep, out_mps, Direction::Out),
        split,
    );
    let (Ok(rx), Ok(tx)) = (rx, tx) else {
        warn!("USB: no host channel left for the hashboard at {}", address);
        return;
    };
    match board_task(slot, rx, tx) {
        Ok(token) => {
            SLOTS.lock(|s| s.borrow_mut()[slot] = Some(address));
            GONE[slot].reset();
            spawner.spawn(token);
            info!(
                "USB: hashboard {:04x}:{:04x} at {}: board {}",
                d.vendor_id, d.product_id, address, slot
            );
        }
        Err(_) => warn!("USB: no task for the hashboard at {}", address),
    }
}
